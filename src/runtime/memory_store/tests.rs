use super::*;

#[test]
fn markdown_memory_store_supports_plain_encrypted_and_consolidation() {
    let dir = std::env::temp_dir().join(format!("omega_md_mem_{}", new_uuid()));
    let _ = std::fs::remove_dir_all(&dir);

    // Generate deterministic test-only key material instead of embedding a secret-looking
    // passphrase. The value is intentionally stable so this remains a reproducible fixture.
    let test_secret: String = (0..32).map(|i| (b'a' + (i % 26) as u8) as char).collect();
    let test_salt: Vec<u8> = (0..16).map(|i| 0xA0u8.wrapping_add(i)).collect();
    let vault = Vault::from_secret(&test_secret, &test_salt, 10_000).expect("create vault");
    let store = MarkdownMemoryStore::open_encrypted(&dir, vault).expect("open encrypted");

    let e1 = MemoryEntry::new(
        "ops",
        "Oracle Cloud Firewall",
        "Keep inbound ports closed behind Cloudflare Tunnel.",
        vec!["network".into(), "security".into()],
        0.9,
    );
    let e2 = MemoryEntry::new(
        "ops",
        "Temp Note",
        "Ephemeral scratchpad note.",
        vec!["scratch".into()],
        0.1,
    );
    let id1 = store.store(e1).expect("store e1");
    let id2 = store.store(e2).expect("store e2");

    let hits = store
        .recall(&MemoryQuery::new("Cloudflare Tunnel"))
        .expect("recall");
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].entry.entry_id, id1);

    // Consolidate with 0.5 decay and 0.2 floor: e2 (0.05) pruned, e1 (0.45) retained.
    let report = store.consolidate(0.5, 0.2).expect("consolidate");
    assert_eq!(report.pruned, 1);
    assert_eq!(report.decayed, 1);
    assert!(store.get(id1).expect("get e1").is_some());
    assert!(store.get(id2).expect("get e2").is_none());

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn in_memory_vector_index_ranks_by_cosine_similarity() {
    let idx = InMemoryVectorIndex::new();
    let a = new_uuid();
    let b = new_uuid();
    idx.upsert(a, &[1.0, 0.0, 0.0]).expect("upsert a");
    idx.upsert(b, &[0.0, 1.0, 0.0]).expect("upsert b");

    let top = idx.search(&[0.9, 0.1, 0.0], 1).expect("search");
    assert_eq!(top.len(), 1);
    assert_eq!(top[0].0, a);
}

#[cfg(feature = "sqlite")]
#[test]
fn sqlite_fts5_memory_store_recalls_and_consolidates() {
    let store = SqliteMemoryStore::open_in_memory().expect("open fts5 store");
    let e1 = MemoryEntry::new(
        "kernel",
        "Adaptive Valve Tuning",
        "Tighten max_calls_per_minute on upstream 429 spikes.",
        vec!["mcp".into(), "valve".into()],
        0.85,
    );
    let e2 = MemoryEntry::new(
        "kernel",
        "Stale Note",
        "Temporary log snippet.",
        vec!["temp".into()],
        0.15,
    );
    let id1 = store.store(e1).expect("store e1");
    let id2 = store.store(e2).expect("store e2");

    let hits = store
        .recall(&MemoryQuery::new("upstream 429 valve"))
        .expect("fts5 recall");
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].entry.entry_id, id1);

    let report = store.consolidate(0.5, 0.2).expect("consolidate");
    assert_eq!(report.pruned, 1);
    assert_eq!(report.decayed, 1);
    assert!(store.get(id1).expect("get e1").is_some());
    assert!(store.get(id2).expect("get e2").is_none());
}

#[cfg(feature = "sqlite")]
#[test]
fn sqlite_lexical_fallback_works_without_fts5() {
    let mut store = SqliteMemoryStore::open_in_memory().expect("open store");
    store.fts5_enabled = false;
    assert!(!store.fts5_enabled());

    let e1 = MemoryEntry::new(
        "ops",
        "Systemd Cgroups Guard",
        "Enforce MemoryMax and CPUQuota for daemon isolation.",
        vec!["linux".into(), "cgroups".into()],
        0.9,
    );
    let e2 = MemoryEntry::new(
        "ops",
        "Unrelated Entry",
        "Nothing about isolation here.",
        vec!["misc".into()],
        0.1,
    );
    let id1 = store.store(e1).expect("store e1");
    let id2 = store.store(e2).expect("store e2");

    let hits = store
        .recall(&MemoryQuery::new("MemoryMax cgroups"))
        .expect("fallback recall");
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].entry.entry_id, id1);

    let report = store.consolidate(0.5, 0.2).expect("consolidate");
    assert_eq!(report.pruned, 1);
    assert_eq!(report.decayed, 1);
    assert!(store.get(id1).expect("get e1").is_some());
    assert!(store.get(id2).expect("get e2").is_none());
}
