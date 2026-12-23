use anyhow::{bail, Context, Result};
use omega_cognitive_kernel::safety::crypto::sha256;
use serde::{Deserialize, Serialize};
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use super::mcp_proxy::McpProxyPolicy;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct PolicyVersionRecord {
    pub(crate) policy_name: String,
    pub(crate) version: u64,
    pub(crate) created_at_ms: u64,
    pub(crate) sha256: String,
    pub(crate) actor: String,
    pub(crate) note: String,
    pub(crate) restored_from_version: Option<u64>,
    pub(crate) policy: McpProxyPolicy,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct PolicyHead {
    policy_name: String,
    current_version: u64,
    updated_at_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct PolicyAuditEvent {
    pub(crate) ts_ms: u64,
    pub(crate) policy_name: String,
    pub(crate) action: String,
    pub(crate) from_version: Option<u64>,
    pub(crate) to_version: u64,
    pub(crate) restored_from_version: Option<u64>,
    pub(crate) sha256: String,
    pub(crate) actor: String,
    pub(crate) note: String,
}

pub(crate) fn validate_policy_name(name: &str) -> Result<String> {
    let trimmed = name.trim();
    if trimmed.is_empty()
        || trimmed.contains('/')
        || trimmed.contains('\\')
        || trimmed.contains("..")
        || !trimmed
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        bail!(
            "invalid policy name {name:?}; expected non-empty ASCII alphanumeric, '-' or '_' characters"
        );
    }
    Ok(trimmed.to_string())
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

static POLICY_TMP_SEQ: AtomicU64 = AtomicU64::new(0);

fn atomic_write_json(path: &Path, bytes: &[u8]) -> Result<()> {
    let seq = POLICY_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let mut tmp_os = path.as_os_str().to_os_string();
    tmp_os.push(format!(".tmp.{}.{seq}", std::process::id()));
    let tmp_path = PathBuf::from(tmp_os);
    let write_res: Result<()> = (|| {
        let mut opts = OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut f = opts
            .open(&tmp_path)
            .with_context(|| format!("failed to create temp policy file {}", tmp_path.display()))?;
        f.write_all(bytes)?;
        f.sync_all()?;
        Ok(())
    })();
    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }
    if let Err(err) = fs::rename(&tmp_path, path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(err).with_context(|| {
            format!(
                "failed to atomically rename {} -> {}",
                tmp_path.display(),
                path.display()
            )
        });
    }
    #[cfg(unix)]
    {
        let parent = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        let dir = File::open(parent).with_context(|| {
            format!(
                "failed to open policy directory for sync {}",
                parent.display()
            )
        })?;
        dir.sync_all()
            .with_context(|| format!("failed to sync policy directory {}", parent.display()))?;
    }
    Ok(())
}

fn hex_sha256(bytes: &[u8]) -> String {
    let digest = sha256(bytes);
    let mut out = String::with_capacity(64);
    for b in digest {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

pub(crate) struct PolicyStore {
    root: PathBuf,
}

impl PolicyStore {
    pub(crate) fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    fn policy_dir(&self, name: &str) -> PathBuf {
        self.root.join(name)
    }

    fn versions_dir(&self, name: &str) -> PathBuf {
        self.policy_dir(name).join("versions")
    }

    fn version_path(&self, name: &str, version: u64) -> PathBuf {
        self.versions_dir(name).join(format!("v{version:04}.json"))
    }

    fn head_path(&self, name: &str) -> PathBuf {
        self.policy_dir(name).join("head.json")
    }

    fn audit_path(&self) -> PathBuf {
        self.root.join("audit.jsonl")
    }

    fn read_head(&self, name: &str) -> Result<Option<PolicyHead>> {
        let hp = self.head_path(name);
        if !hp.exists() {
            return Ok(None);
        }
        let raw = fs::read_to_string(&hp)
            .with_context(|| format!("failed to read policy head {}", hp.display()))?;
        let head: PolicyHead = serde_json::from_str(&raw)
            .with_context(|| format!("failed to parse policy head {}", hp.display()))?;
        Ok(Some(head))
    }

    pub(crate) fn load_version(&self, name: &str, version: u64) -> Result<PolicyVersionRecord> {
        let name = validate_policy_name(name)?;
        let vp = self.version_path(&name, version);
        let raw = fs::read_to_string(&vp).with_context(|| {
            format!(
                "policy '{name}' version {version} not found at {}",
                vp.display()
            )
        })?;
        let rec: PolicyVersionRecord = serde_json::from_str(&raw)
            .with_context(|| format!("failed to parse policy version {}", vp.display()))?;
        let canonical = serde_json::to_vec(&rec.policy)?;
        let actual_sha = hex_sha256(&canonical);
        if !actual_sha.eq_ignore_ascii_case(rec.sha256.trim()) {
            bail!(
                "policy '{name}' v{version} failed SHA-256 integrity check (expected {}, got {actual_sha})",
                rec.sha256
            );
        }
        rec.policy.validate()?;
        Ok(rec)
    }

    pub(crate) fn load_current(&self, name: &str) -> Result<PolicyVersionRecord> {
        let name = validate_policy_name(name)?;
        let head = self
            .read_head(&name)?
            .ok_or_else(|| anyhow::anyhow!("policy '{name}' has no imported versions"))?;
        self.load_version(&name, head.current_version)
    }

    pub(crate) fn import_file(
        &self,
        name: &str,
        file: &Path,
        actor: &str,
        note: Option<&str>,
    ) -> Result<PolicyVersionRecord> {
        let policy = McpProxyPolicy::load(file)?;
        let note_text = note
            .map(str::to_string)
            .unwrap_or_else(|| format!("imported from {}", file.display()));
        self.commit_new_version(name, policy, "import", None, actor, &note_text)
    }

    pub(crate) fn rollback(
        &self,
        name: &str,
        target_version: u64,
        actor: &str,
        note: Option<&str>,
    ) -> Result<PolicyVersionRecord> {
        let target = self.load_version(name, target_version)?;
        let note_text = note
            .map(str::to_string)
            .unwrap_or_else(|| format!("rollback to v{target_version}"));
        self.commit_new_version(
            name,
            target.policy,
            "rollback",
            Some(target_version),
            actor,
            &note_text,
        )
    }

    fn commit_new_version(
        &self,
        name: &str,
        policy: McpProxyPolicy,
        action: &str,
        restored_from_version: Option<u64>,
        actor: &str,
        note: &str,
    ) -> Result<PolicyVersionRecord> {
        let name = validate_policy_name(name)?;
        policy.validate()?;

        fs::create_dir_all(self.versions_dir(&name))?;
        let head = self.read_head(&name)?;
        let from_version = head.as_ref().map(|h| h.current_version);
        let next_version = from_version.unwrap_or(0) + 1;
        let ts = now_ms();

        let canonical_policy_json = serde_json::to_vec(&policy)?;
        let digest = hex_sha256(&canonical_policy_json);

        let record = PolicyVersionRecord {
            policy_name: name.clone(),
            version: next_version,
            created_at_ms: ts,
            sha256: digest.clone(),
            actor: actor.trim().to_string(),
            note: note.trim().to_string(),
            restored_from_version,
            policy,
        };

        // Write immutable version snapshot atomically via unique temp file + fsync.
        let vp = self.version_path(&name, next_version);
        atomic_write_json(&vp, serde_json::to_string_pretty(&record)?.as_bytes())?;

        // Update head pointer atomically.
        let new_head = PolicyHead {
            policy_name: name.clone(),
            current_version: next_version,
            updated_at_ms: ts,
        };
        let hp = self.head_path(&name);
        atomic_write_json(&hp, serde_json::to_string_pretty(&new_head)?.as_bytes())?;

        // Append chronological audit event.
        let event = PolicyAuditEvent {
            ts_ms: ts,
            policy_name: name,
            action: action.to_string(),
            from_version,
            to_version: next_version,
            restored_from_version,
            sha256: digest,
            actor: actor.trim().to_string(),
            note: note.trim().to_string(),
        };
        let ap = self.audit_path();
        if let Some(parent) = ap.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut file = OpenOptions::new().create(true).append(true).open(&ap)?;
        writeln!(file, "{}", serde_json::to_string(&event)?)?;
        file.flush()?;

        Ok(record)
    }

    pub(crate) fn history(&self, name: &str) -> Result<(Option<u64>, Vec<PolicyVersionRecord>)> {
        let name = validate_policy_name(name)?;
        let current = self.read_head(&name)?.map(|h| h.current_version);
        let vdir = self.versions_dir(&name);
        if !vdir.exists() {
            return Ok((current, Vec::new()));
        }
        let mut records = Vec::new();
        for entry in fs::read_dir(&vdir)? {
            let entry = entry?;
            let path = entry.path();
            if path.extension().and_then(|s| s.to_str()) != Some("json") {
                continue;
            }
            let raw = fs::read_to_string(&path)?;
            let rec: PolicyVersionRecord = serde_json::from_str(&raw)?;
            records.push(rec);
        }
        records.sort_by_key(|r| r.version);
        Ok((current, records))
    }

    pub(crate) fn diff_versions(
        &self,
        name: &str,
        from_version: u64,
        to_version: u64,
    ) -> Result<String> {
        let left = self.load_version(name, from_version)?;
        let right = self.load_version(name, to_version)?;
        let left_str = serde_json::to_string_pretty(&left.policy)?;
        let right_str = serde_json::to_string_pretty(&right.policy)?;
        Ok(render_line_diff(
            &format!("{name}@v{from_version}"),
            &left_str,
            &format!("{name}@v{to_version}"),
            &right_str,
        ))
    }

    pub(crate) fn export_policy(
        &self,
        name: &str,
        version: Option<u64>,
        format: &str,
    ) -> Result<String> {
        let rec = match version {
            Some(v) => self.load_version(name, v)?,
            None => self.load_current(name)?,
        };
        match format.trim().to_ascii_lowercase().as_str() {
            "json" => Ok(serde_json::to_string_pretty(&rec.policy)? + "\n"),
            "toml" => {
                #[cfg(feature = "toml")]
                {
                    Ok(toml::to_string_pretty(&rec.policy)?)
                }
                #[cfg(not(feature = "toml"))]
                {
                    bail!("TOML export requires building with the `toml` feature");
                }
            }
            other => bail!("unsupported export format {other:?}; expected json or toml"),
        }
    }

    pub(crate) fn read_audit_log(
        &self,
        filter_name: Option<&str>,
    ) -> Result<Vec<PolicyAuditEvent>> {
        let filter = match filter_name {
            Some(n) => Some(validate_policy_name(n)?),
            None => None,
        };
        let ap = self.audit_path();
        if !ap.exists() {
            return Ok(Vec::new());
        }
        let raw = fs::read_to_string(&ap)?;
        let mut events = Vec::new();
        for line in raw.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let ev: PolicyAuditEvent = serde_json::from_str(trimmed)?;
            if let Some(ref want) = filter {
                if &ev.policy_name != want {
                    continue;
                }
            }
            events.push(ev);
        }
        Ok(events)
    }
}

fn render_line_diff(left_label: &str, left: &str, right_label: &str, right: &str) -> String {
    let a: Vec<&str> = left.lines().collect();
    let b: Vec<&str> = right.lines().collect();
    let n = a.len();
    let m = b.len();

    // Standard LCS DP table (policy files are small declarative configs).
    let mut dp = vec![vec![0usize; m + 1]; n + 1];
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            dp[i][j] = if a[i] == b[j] {
                dp[i + 1][j + 1] + 1
            } else {
                dp[i + 1][j].max(dp[i][j + 1])
            };
        }
    }

    let mut out = format!("--- {left_label}\n+++ {right_label}\n");
    let mut i = 0;
    let mut j = 0;
    let mut has_changes = false;
    while i < n && j < m {
        if a[i] == b[j] {
            out.push_str(&format!("  {}\n", a[i]));
            i += 1;
            j += 1;
        } else if dp[i + 1][j] >= dp[i][j + 1] {
            out.push_str(&format!("- {}\n", a[i]));
            has_changes = true;
            i += 1;
        } else {
            out.push_str(&format!("+ {}\n", b[j]));
            has_changes = true;
            j += 1;
        }
    }
    while i < n {
        out.push_str(&format!("- {}\n", a[i]));
        has_changes = true;
        i += 1;
    }
    while j < m {
        out.push_str(&format!("+ {}\n", b[j]));
        has_changes = true;
        j += 1;
    }
    if !has_changes {
        out.push_str("(no policy differences)\n");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_store_dir(prefix: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("{prefix}-{}-{}", std::process::id(), now_ms()));
        fs::create_dir_all(&dir).expect("create temp dir");
        dir
    }

    #[test]
    fn policy_store_import_diff_rollback_export_and_filtered_audit() {
        let dir = temp_store_dir("omega-policy-store");
        let store = PolicyStore::new(dir.join("policies"));

        let v1_file = dir.join("p1.json");
        fs::write(
            &v1_file,
            r#"{
  "default_action": "allow",
  "deny_tools": ["delete_*"],
  "max_calls_per_minute": 20
}"#,
        )
        .expect("write v1");

        let v2_file = dir.join("p2.json");
        fs::write(
            &v2_file,
            r#"{
  "default_action": "allow",
  "deny_tools": ["delete_*", "drop_table"],
  "max_calls_per_minute": 5
}"#,
        )
        .expect("write v2");

        let other_file = dir.join("other.json");
        fs::write(&other_file, r#"{"default_action": "deny"}"#).expect("write other");

        let r1 = store
            .import_file("fs-guard", &v1_file, "alice", Some("initial policy"))
            .expect("import v1");
        assert_eq!(r1.version, 1);

        let r2 = store
            .import_file("fs-guard", &v2_file, "alice", Some("tighten rate"))
            .expect("import v2");
        assert_eq!(r2.version, 2);

        store
            .import_file("gh-guard", &other_file, "bob", Some("github policy"))
            .expect("import other");

        let diff = store.diff_versions("fs-guard", 1, 2).expect("diff");
        assert!(diff.contains("-   \"max_calls_per_minute\": 20"));
        assert!(diff.contains("+   \"max_calls_per_minute\": 5"));
        assert!(diff.contains("+     \"drop_table\""));

        // Rollback fs-guard to v1 -> creates v3 with v1's exact policy.
        let r3 = store
            .rollback("fs-guard", 1, "alice", Some("revert rate limit"))
            .expect("rollback to v1");
        assert_eq!(r3.version, 3);
        assert_eq!(r3.restored_from_version, Some(1));
        assert_eq!(r3.sha256, r1.sha256);

        let (current, hist) = store.history("fs-guard").expect("history");
        assert_eq!(current, Some(3));
        assert_eq!(hist.len(), 3);

        // Export current (v3) and historical (v2) in JSON.
        let exported_v3 = store
            .export_policy("fs-guard", None, "json")
            .expect("export json v3");
        assert!(exported_v3.contains("\"max_calls_per_minute\": 20"));
        let exported_json = store
            .export_policy("fs-guard", Some(2), "json")
            .expect("export json v2");
        assert!(exported_json.contains("\"drop_table\""));

        // Audit log chronological & filterable by policy name.
        let all_audit = store.read_audit_log(None).expect("all audit");
        assert_eq!(all_audit.len(), 4);
        let fs_audit = store
            .read_audit_log(Some("fs-guard"))
            .expect("filtered audit");
        assert_eq!(fs_audit.len(), 3);
        assert_eq!(fs_audit[0].action, "import");
        assert_eq!(fs_audit[1].action, "import");
        assert_eq!(fs_audit[2].action, "rollback");
        assert_eq!(fs_audit[2].to_version, 3);
        assert_eq!(fs_audit[2].restored_from_version, Some(1));

        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn validate_policy_name_rejects_traversal() {
        assert!(validate_policy_name("../evil").is_err());
        assert!(validate_policy_name("a/b").is_err());
        assert!(validate_policy_name("").is_err());
        assert_eq!(
            validate_policy_name("fs-guard_1").expect("valid"),
            "fs-guard_1"
        );
    }

    #[cfg(feature = "toml")]
    #[test]
    fn policy_store_supports_toml_import_and_export() {
        let dir = temp_store_dir("omega-policy-toml");
        let store = PolicyStore::new(dir.join("policies"));
        let toml_file = dir.join("p1.toml");
        fs::write(
            &toml_file,
            "default_action = \"allow\"\ndeny_tools = [\"delete_*\"]\nmax_calls_per_minute = 15\n",
        )
        .expect("write toml");
        let rec = store
            .import_file("toml-guard", &toml_file, "alice", None)
            .expect("import toml");
        assert_eq!(rec.version, 1);
        let exported = store
            .export_policy("toml-guard", None, "toml")
            .expect("export toml");
        assert!(exported.contains("max_calls_per_minute = 15"));
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn policy_store_rejects_tampered_policy_version_fail_closed() {
        let dir = temp_store_dir("omega-policy-tamper");
        let store = PolicyStore::new(dir.join("policies"));
        let p_file = dir.join("p1.json");
        fs::write(
            &p_file,
            r#"{"default_action":"deny","deny_tools":["delete_*"]}"#,
        )
        .expect("write policy");
        let rec = store
            .import_file("tamper-guard", &p_file, "alice", None)
            .expect("import");
        assert_eq!(rec.version, 1);

        let vp = dir
            .join("policies")
            .join("tamper-guard")
            .join("versions")
            .join("v0001.json");
        let raw = fs::read_to_string(&vp).expect("read version");
        let tampered = raw.replace(r#""deny""#, r#""allow""#);
        fs::write(&vp, tampered).expect("write tampered");

        let err = store
            .load_current("tamper-guard")
            .expect_err("tampered policy must fail SHA-256 check");
        assert!(err.to_string().contains("SHA-256 integrity check"));
        let _ = fs::remove_dir_all(dir);
    }
}
