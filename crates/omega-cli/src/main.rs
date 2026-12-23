#![forbid(unsafe_code)]

use anyhow::Result;
use clap::{Parser, Subcommand};
use omega_cli::{
    evaluate_autonomy, parse_autonomy_level, parse_risk_tier, render_v6_contract_json,
    validate_plan_file,
};
use omega_core::AutonomyLevel;
use std::path::PathBuf;

#[derive(Debug, Parser)]
#[command(
    name = "omega-agent",
    version,
    about = "Omega Cognitive Kernel v6.0 Bounded Autonomous Agent CLI"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Print the frozen v6.0 contract manifest (including default L2BoundedReversible posture).
    Contract,
    /// Evaluate an action risk tier against the v6.0 AutonomyPolicy.
    AutonomyCheck {
        /// Autonomy level (defaults to l2_bounded_reversible).
        #[arg(long, default_value = "l2_bounded_reversible")]
        level: String,
        /// Action risk tier (read | click_safe | reversible_write | destructive).
        #[arg(long)]
        tier: String,
        /// Target path, branch, or scope string.
        #[arg(long, default_value = "repo")]
        scope: String,
        /// Set when a rollback checkpoint was recorded before a reversible write.
        #[arg(long)]
        checkpoint: bool,
        /// Set when executing inside a hard-isolated zero-credential sandbox container.
        #[arg(long)]
        sandbox: bool,
        /// Simulate an active emergency kill switch.
        #[arg(long)]
        kill_switch: bool,
    },
    /// Validate a PlanGraph JSON file for dependency integrity and acyclicity.
    PlanValidate {
        /// Path to a serialized PlanGraph JSON file.
        #[arg(long)]
        file: PathBuf,
    },
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    match cli.command {
        Command::Contract => {
            println!("{}", render_v6_contract_json()?);
        }
        Command::AutonomyCheck {
            level,
            tier,
            scope,
            checkpoint,
            sandbox,
            kill_switch,
        } => {
            let level: AutonomyLevel = parse_autonomy_level(&level)?;
            let tier = parse_risk_tier(&tier)?;
            let decision = evaluate_autonomy(level, tier, &scope, checkpoint, sandbox, kill_switch);
            println!("{}", serde_json::to_string_pretty(&decision)?);
        }
        Command::PlanValidate { file } => {
            let (order, ready) = validate_plan_file(&file)?;
            let summary = serde_json::json!({
                "valid": true,
                "topological_order": order,
                "ready_nodes": ready,
            });
            println!("{}", serde_json::to_string_pretty(&summary)?);
        }
    }
    Ok(())
}
