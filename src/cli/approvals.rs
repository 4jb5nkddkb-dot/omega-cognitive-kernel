use anyhow::{anyhow, Result};
use omega_cognitive_kernel::runtime::approvals::{ApprovalStatus, ApprovalStore};
use std::path::Path;
use uuid::Uuid;

pub(crate) fn run_approvals_list(
    state_dir: &Path,
    status: Option<&str>,
    as_json: bool,
) -> Result<()> {
    let filter = match status {
        Some(raw) => Some(ApprovalStatus::parse(raw).ok_or_else(|| {
            anyhow!("invalid --status '{raw}'; expected pending, approved, denied, or expired")
        })?),
        None => None,
    };
    let store = ApprovalStore::open(state_dir.join("approvals.json"))
        .map_err(|error| anyhow!("open approval store: {error}"))?;
    let tickets = store
        .list(filter)
        .map_err(|error| anyhow!("list approval tickets: {error}"))?;

    if as_json {
        println!("{}", serde_json::to_string_pretty(&tickets)?);
        return Ok(());
    }
    if tickets.is_empty() {
        println!("No approval tickets found in {}.", state_dir.display());
        return Ok(());
    }
    println!(
        "{:<36}  {:<10}  {:<24}  {:<8}  REASON",
        "TICKET ID", "STATUS", "TOOL", "CONSUMED"
    );
    for t in tickets {
        println!(
            "{:<36}  {:<10}  {:<24}  {:<8}  {}",
            t.ticket_id,
            t.status.as_str(),
            format!("{}/{}", t.server, t.tool),
            if t.consumed { "yes" } else { "no" },
            t.reason
        );
    }
    Ok(())
}

pub(crate) fn run_approvals_decide(
    state_dir: &Path,
    id: &str,
    approve: bool,
    actor: &str,
    note: Option<&str>,
    as_json: bool,
) -> Result<()> {
    let ticket_id = Uuid::parse_str(id.trim())
        .map_err(|error| anyhow!("invalid ticket UUID '{id}': {error}"))?;
    let store = ApprovalStore::open(state_dir.join("approvals.json"))
        .map_err(|error| anyhow!("open approval store: {error}"))?;
    let updated = if approve {
        store
            .approve(ticket_id, actor, note.map(ToString::to_string))
            .map_err(|error| anyhow!("{error}"))?
    } else {
        store
            .deny(ticket_id, actor, note.map(ToString::to_string))
            .map_err(|error| anyhow!("{error}"))?
    };

    if as_json {
        println!("{}", serde_json::to_string_pretty(&updated)?);
    } else {
        println!(
            "Ticket {} marked {} by {} ({}/{}).",
            updated.ticket_id,
            updated.status.as_str(),
            actor,
            updated.server,
            updated.tool
        );
    }
    Ok(())
}
