//! Thin converged `omega-kernel agent <subcommand>` dispatcher delegating all
//! business logic directly to [`omega_agent::runner`].

use anyhow::{bail, Result};
use omega_agent::repo_map::{build_repo_map, RepoMapOptions};
use omega_agent::runner::{
    build_pr_summary_markdown, collect_follow_up_context, consolidate_memory_file,
    deny_repo_fix_hitl, discover_mcp_tools_json, evaluate_autonomy, inspect_repo_world_json,
    parse_autonomy_level, parse_risk_tier, probe_sandboxes_json, render_top_view,
    render_v6_contract_json, resolve_cli_llm_options, resume_repo_fix_hitl, run_repo_fix_goal,
    run_repo_fix_plan_with_options, start_collab_server, validate_plan_file, GoalFixOptions,
    McpDiscoverOptions, McpServerAttachment, RepoFixOptions,
};
use omega_agent::sandbox::{SandboxConfig, SandboxMode};
use std::time::Duration;

use crate::cli::args::AgentAction;

fn normalize_test_command(raw_args: &[String]) -> Vec<String> {
    if raw_args.len() == 1 {
        raw_args[0]
            .split_whitespace()
            .map(ToString::to_string)
            .collect()
    } else {
        raw_args.to_vec()
    }
}

pub(crate) fn handle(action: &AgentAction) -> Result<()> {
    match action {
        AgentAction::Contract => {
            println!(
                "{}",
                render_v6_contract_json().map_err(|e| anyhow::anyhow!("{e}"))?
            );
        }
        AgentAction::AutonomyCheck {
            level,
            tier,
            scope,
            checkpoint,
            sandbox,
            kill_switch,
        } => {
            let level = parse_autonomy_level(level).map_err(|e| anyhow::anyhow!("{e}"))?;
            let tier = parse_risk_tier(tier).map_err(|e| anyhow::anyhow!("{e}"))?;
            let decision =
                evaluate_autonomy(level, tier, scope, *checkpoint, *sandbox, *kill_switch);
            println!("{}", serde_json::to_string_pretty(&decision)?);
        }
        AgentAction::PlanValidate { file } => {
            let (order, ready) = validate_plan_file(file).map_err(|e| anyhow::anyhow!("{e}"))?;
            let summary = serde_json::json!({
                "valid": true,
                "topological_order": order,
                "ready_nodes": ready,
            });
            println!("{}", serde_json::to_string_pretty(&summary)?);
        }
        AgentAction::FixRepo(args) => {
            let crate::cli::args::FixRepoArgs {
                repo,
                plan,
                goal,
                test_cmd,
                files,
                max_replans,
                branch,
                commit_message,
                include_git_push,
                state,
                level,
                memory,
                llm_provider,
                llm_base_url,
                llm_model,
                verifier_model,
                llm_api_key_env,
                llm_timeout_secs,
                llm_input_cost_micros_per_1k,
                llm_output_cost_micros_per_1k,
                allow_insecure_http,
                skip_verifier,
                mcp_server,
                mcp_stdio_cmd,
                mcp_stdio_args,
                mcp_http_url,
                mcp_bearer_env,
                mcp_allow_read,
                mcp_deny_tool,
                mcp_trust_read_only_hint,
                repo_subdir,
                follow_up,
                max_tokens,
                max_cost_micros,
                pr_summary_out,
                sandbox,
                sandbox_image,
            } = args.as_ref();
            let level = parse_autonomy_level(level).map_err(|e| anyhow::anyhow!("{e}"))?;
            let sandbox_mode = SandboxMode::parse(sandbox).map_err(|e| anyhow::anyhow!("{e}"))?;
            let sandbox_cfg =
                SandboxConfig::with_mode(sandbox_mode).with_docker_image(sandbox_image.clone());
            let llm = resolve_cli_llm_options(
                llm_provider,
                llm_base_url.as_deref(),
                llm_model.as_deref(),
                verifier_model.as_deref(),
                llm_api_key_env.as_deref(),
                *llm_timeout_secs,
                *llm_input_cost_micros_per_1k,
                *llm_output_cost_micros_per_1k,
                *allow_insecure_http,
            )
            .map_err(|e| anyhow::anyhow!("{e}"))?;
            let base = RepoFixOptions {
                level,
                memory_path: memory.clone(),
                llm,
                skip_verifier: *skip_verifier,
                sandbox: sandbox_cfg,
            };
            let mut mcp_servers = Vec::new();
            if mcp_stdio_cmd.is_some() || mcp_http_url.is_some() {
                mcp_servers.push(McpServerAttachment {
                    server_name: mcp_server.clone(),
                    stdio_command: mcp_stdio_cmd.clone(),
                    stdio_args: mcp_stdio_args.clone(),
                    http_url: mcp_http_url.clone(),
                    bearer_token: None,
                    bearer_token_env: mcp_bearer_env.clone(),
                    allow_insecure_http: *allow_insecure_http,
                    timeout_secs: *llm_timeout_secs,
                    allow_read_tools: mcp_allow_read.clone(),
                    deny_tools: mcp_deny_tool.clone(),
                    trust_read_only_hint: *mcp_trust_read_only_hint,
                });
            }
            let report = match (plan, goal) {
                (Some(plan_path), None) => {
                    run_repo_fix_plan_with_options(repo, plan_path, state, &base)
                        .map_err(|e| anyhow::anyhow!("{e}"))?
                }
                (None, Some(objective)) => {
                    let test_command = normalize_test_command(test_cmd);
                    if test_command.is_empty() {
                        bail!("--test-cmd is required when using --goal mode");
                    }
                    let follow_up_context = if *follow_up {
                        Some(
                            collect_follow_up_context(repo, None, None)
                                .map_err(|e| anyhow::anyhow!("{e}"))?,
                        )
                    } else {
                        None
                    };
                    let report = run_repo_fix_goal(
                        repo,
                        state,
                        &GoalFixOptions {
                            objective: objective.clone(),
                            test_command: test_command.clone(),
                            target_files: files.clone(),
                            max_replans: *max_replans,
                            include_destructive_push: *include_git_push,
                            create_branch: if *follow_up { None } else { branch.clone() },
                            commit_message: commit_message.clone(),
                            mcp_servers,
                            follow_up_context,
                            repo_subdir: repo_subdir.clone(),
                            max_tokens: *max_tokens,
                            max_cost_micros: *max_cost_micros,
                            base,
                        },
                    )
                    .map_err(|e| anyhow::anyhow!("{e}"))?;
                    if let Some(out_path) = pr_summary_out {
                        let md = build_pr_summary_markdown(repo, &report, objective, &test_command);
                        std::fs::write(out_path, md)?;
                    }
                    report
                }
                (None, None) => bail!("either --plan <FILE> or --goal <TEXT> must be provided"),
                (Some(_), Some(_)) => bail!("--plan and --goal are mutually exclusive"),
            };
            println!("{}", serde_json::to_string_pretty(&report)?);
        }
        AgentAction::Resume(args) => {
            let report = match (&args.approve_node, &args.deny_node) {
                (Some(node_id), None) => {
                    let level =
                        parse_autonomy_level(&args.level).map_err(|e| anyhow::anyhow!("{e}"))?;
                    let llm = resolve_cli_llm_options(
                        &args.llm_provider,
                        args.llm_base_url.as_deref(),
                        args.llm_model.as_deref(),
                        args.verifier_model.as_deref(),
                        args.llm_api_key_env.as_deref(),
                        args.llm_timeout_secs,
                        args.llm_input_cost_micros_per_1k,
                        args.llm_output_cost_micros_per_1k,
                        args.allow_insecure_http,
                    )
                    .map_err(|e| anyhow::anyhow!("{e}"))?;
                    let options = RepoFixOptions {
                        level,
                        memory_path: args.memory.clone(),
                        llm,
                        skip_verifier: args.skip_verifier,
                        sandbox: SandboxConfig::with_mode(
                            SandboxMode::parse(&args.sandbox)
                                .map_err(|e| anyhow::anyhow!("{e}"))?,
                        )
                        .with_docker_image(args.sandbox_image.clone()),
                    };
                    resume_repo_fix_hitl(&args.repo, &args.state, node_id, &options)
                        .map_err(|e| anyhow::anyhow!("{e}"))?
                }
                (None, Some(node_id)) => deny_repo_fix_hitl(&args.state, node_id, &args.reason)
                    .map_err(|e| anyhow::anyhow!("{e}"))?,
                (None, None) => bail!("either --approve-node <ID> or --deny-node <ID> is required"),
                (Some(_), Some(_)) => {
                    bail!("--approve-node and --deny-node are mutually exclusive")
                }
            };
            println!("{}", serde_json::to_string_pretty(&report)?);
        }
        AgentAction::WorldInspect { repo, watch } => {
            println!(
                "{}",
                inspect_repo_world_json(repo, watch.clone()).map_err(|e| anyhow::anyhow!("{e}"))?
            );
        }
        AgentAction::MemoryConsolidate { file } => {
            println!(
                "{}",
                consolidate_memory_file(file).map_err(|e| anyhow::anyhow!("{e}"))?
            );
        }
        AgentAction::Top { state, repo } => {
            print!(
                "{}",
                render_top_view(state, repo.as_deref()).map_err(|e| anyhow::anyhow!("{e}"))?
            );
        }
        AgentAction::CollabServe {
            bind,
            token_env,
            state,
            level,
            max_uptime_secs,
        } => {
            let level = parse_autonomy_level(level).map_err(|e| anyhow::anyhow!("{e}"))?;
            let mut handle = start_collab_server(bind, token_env, state, level)
                .map_err(|e| anyhow::anyhow!("{e}"))?;
            let banner = serde_json::json!({
                "status": "listening",
                "bind_addr": handle.local_addr().to_string(),
                "autonomy_level": level.as_str(),
                "state_path": state,
                "routes": [
                    "GET /healthz",
                    "GET /api/v6/status",
                    "GET /api/v6/events?since=<seq>",
                    "POST /api/v6/plan",
                    "POST /api/v6/guidance",
                    "POST /api/v6/approve",
                    "POST /api/v6/kill-switch"
                ]
            });
            println!("{}", serde_json::to_string_pretty(&banner)?);
            if let Some(secs) = max_uptime_secs {
                std::thread::sleep(Duration::from_secs(*secs));
                handle.shutdown();
            } else {
                loop {
                    std::thread::sleep(Duration::from_secs(3600));
                }
            }
        }
        AgentAction::McpDiscover(args) => {
            let level = parse_autonomy_level(&args.level).map_err(|e| anyhow::anyhow!("{e}"))?;
            let json_out = discover_mcp_tools_json(&McpDiscoverOptions {
                server_name: args.server.clone(),
                stdio_command: args.stdio_cmd.clone(),
                stdio_args: args.stdio_args.clone(),
                http_url: args.http_url.clone(),
                bearer_token: None,
                bearer_token_env: args.bearer_token_env.clone(),
                allow_insecure_http: args.allow_insecure_http,
                timeout_secs: args.timeout_secs,
                allow_read_tools: args.allow_read_tools.clone(),
                deny_tools: args.deny_tools.clone(),
                trust_read_only_hint: args.trust_read_only_hint,
                level,
            })
            .map_err(|e| anyhow::anyhow!("{e}"))?;
            println!("{json_out}");
        }
        AgentAction::SandboxProbe => {
            println!(
                "{}",
                probe_sandboxes_json().map_err(|e| anyhow::anyhow!("{e}"))?
            );
        }
        AgentAction::RepoMap {
            repo,
            subdir,
            focus,
            max_files,
            max_symbols,
            max_bytes,
            json,
        } => {
            let map = build_repo_map(
                repo,
                &RepoMapOptions {
                    subdir: subdir.clone(),
                    focus_text: focus.clone(),
                    max_files: *max_files,
                    max_symbols_per_file: *max_symbols,
                    max_bytes: *max_bytes,
                    ..RepoMapOptions::default()
                },
            )
            .map_err(|e| anyhow::anyhow!("{e}"))?;
            if *json {
                println!("{}", serde_json::to_string_pretty(&map)?);
            } else {
                print!("{}", map.rendered);
            }
        }
        AgentAction::PrCreate(args) => {
            let report = omega_agent::create_github_pr(
                &args.repo,
                &omega_agent::GitHubPrCreateOptions {
                    title: args.title.clone(),
                    body: args.body.clone(),
                    base: args.base.clone(),
                    head: args.head.clone(),
                    draft: args.draft,
                    dry_run: !args.confirm,
                    confirmed: args.confirm,
                },
            )
            .map_err(|e| anyhow::anyhow!("{e}"))?;
            if args.json {
                println!("{}", serde_json::to_string_pretty(&report)?);
            } else if report.dry_run {
                println!(
                    "[dry-run] Pass --confirm to execute: {}",
                    report.command_preview.join(" ")
                );
                println!("Title: {}", report.title);
                println!("Head: {}", report.head_branch);
                if let Some(ref b) = report.base_branch {
                    println!("Base: {b}");
                }
            } else if let Some(ref url) = report.pr_url {
                println!("Created Pull Request: {url}");
            } else {
                println!("{}", report.stdout);
            }
        }
        AgentAction::RepoConfig { repo, query } => {
            let out = omega_agent::inspect_repo_ecosystem_json(repo, query.as_deref())
                .map_err(|e| anyhow::anyhow!("{e}"))?;
            println!("{out}");
        }
        AgentAction::ReactFix(args) => {
            let level = parse_autonomy_level(&args.level).map_err(|e| anyhow::anyhow!("{e}"))?;
            let sandbox_mode =
                SandboxMode::parse(&args.sandbox).map_err(|e| anyhow::anyhow!("{e}"))?;
            let sandbox_cfg = SandboxConfig {
                mode: sandbox_mode,
                docker_image: args.sandbox_image.clone(),
                ..SandboxConfig::default()
            };
            let mut llm = resolve_cli_llm_options(
                &args.llm_provider,
                args.llm_base_url.as_deref(),
                args.llm_model.as_deref(),
                None,
                args.llm_api_key_env.as_deref(),
                60,
                0,
                0,
                args.allow_insecure_http,
            )
            .map_err(|e| anyhow::anyhow!("{e}"))?;
            let fast_tier = omega_agent::resolve_cli_fast_tier_options(
                &args.fast_llm_provider,
                args.fast_llm_base_url.as_deref(),
                args.fast_llm_model.as_deref(),
                args.fast_llm_api_key_env.as_deref(),
                60,
                0,
                0,
                args.allow_insecure_http,
            )
            .map_err(|e| anyhow::anyhow!("{e}"))?;
            if let (Some(ref mut primary), Some(fast)) = (&mut llm, fast_tier) {
                primary.fast_tier = Some(fast);
            }
            let report = omega_agent::run_repo_fix_react(
                &args.repo,
                &omega_agent::ReactFixOptions {
                    objective: args.goal.clone(),
                    test_command: normalize_test_command(&args.test_cmd),
                    max_turns: args.max_turns,
                    max_write_actions: args.max_writes,
                    repo_subdir: args.repo_subdir.clone(),
                    create_branch: args.branch.clone(),
                    commit_message: args.commit_message.clone(),
                    max_tokens: args.max_tokens,
                    max_cost_micros: args.max_cost_micros,
                    base: RepoFixOptions {
                        level,
                        memory_path: None,
                        llm,
                        skip_verifier: false,
                        sandbox: sandbox_cfg,
                    },
                    ..omega_agent::ReactFixOptions::default()
                },
            )
            .map_err(|e| anyhow::anyhow!("{e}"))?;
            println!("{}", serde_json::to_string_pretty(&report)?);
        }
        AgentAction::Eval(args) => {
            let suite = omega_agent::resolve_eval_suite(args.suite.as_deref())
                .map_err(|e| anyhow::anyhow!("{e}"))?;
            let engine = omega_agent::EvalEngineMode::parse(&args.engine)
                .map_err(|e| anyhow::anyhow!("{e}"))?;
            let adaptive_routing = omega_agent::AdaptiveCascadeMode::parse(&args.adaptive_routing)
                .map_err(|e| anyhow::anyhow!("{e}"))?;
            let sandbox_mode =
                SandboxMode::parse(&args.sandbox).map_err(|e| anyhow::anyhow!("{e}"))?;
            let sandbox = SandboxConfig {
                mode: sandbox_mode,
                docker_image: args.sandbox_image.clone(),
                ..SandboxConfig::default()
            };
            let llm = if args.offline_reference {
                None
            } else {
                let mut primary = resolve_cli_llm_options(
                    &args.llm_provider,
                    args.llm_base_url.as_deref(),
                    args.llm_model.as_deref(),
                    None,
                    args.llm_api_key_env.as_deref(),
                    60,
                    0,
                    0,
                    args.allow_insecure_http,
                )
                .map_err(|e| anyhow::anyhow!("{e}"))?;
                let fast = omega_agent::resolve_cli_fast_tier_options(
                    &args.fast_llm_provider,
                    args.fast_llm_base_url.as_deref(),
                    args.fast_llm_model.as_deref(),
                    args.fast_llm_api_key_env.as_deref(),
                    60,
                    0,
                    0,
                    args.allow_insecure_http,
                )
                .map_err(|e| anyhow::anyhow!("{e}"))?;
                if let (Some(ref mut p), Some(f)) = (&mut primary, fast) {
                    p.fast_tier = Some(f);
                }
                primary
            };
            let report = omega_agent::run_eval_suite(
                &suite,
                &omega_agent::EvalRunOptions {
                    label: args.label.clone(),
                    engine,
                    llm,
                    sandbox,
                    offline_reference: args.offline_reference,
                    max_tokens_per_task: None,
                    max_cost_micros_per_task: None,
                    adaptive_routing,
                },
            )
            .map_err(|e| anyhow::anyhow!("{e}"))?;
            let json_text = serde_json::to_string_pretty(&report)?;
            if let Some(ref p) = args.out_json {
                std::fs::write(p, &json_text)?;
            }
            if let Some(ref p) = args.out_md {
                std::fs::write(p, &report.markdown)?;
            }
            if args.markdown {
                print!("{}", report.markdown);
            } else {
                println!("{json_text}");
            }
        }
        AgentAction::EvalCompare {
            reports,
            out_md,
            markdown,
        } => {
            if reports.is_empty() {
                bail!("--report requires at least one EvalSuiteReport JSON file");
            }
            let mut loaded = Vec::with_capacity(reports.len());
            for path in reports {
                loaded.push(
                    omega_agent::load_eval_report_file(path).map_err(|e| anyhow::anyhow!("{e}"))?,
                );
            }
            let board = omega_agent::compare_eval_reports(&loaded);
            if let Some(ref p) = out_md {
                std::fs::write(p, &board.markdown)?;
            }
            if *markdown {
                print!("{}", board.markdown);
            } else {
                println!("{}", serde_json::to_string_pretty(&board)?);
            }
        }
        AgentAction::AgentCard(args) => {
            let level = parse_autonomy_level(&args.level).map_err(|e| anyhow::anyhow!("{e}"))?;
            let json_text =
                omega_agent::render_omega_agent_card_json(&omega_agent::A2aCardOptions {
                    service_url: args.url.clone(),
                    name: args.name.clone(),
                    autonomy_level: level,
                    allow_insecure_http: args.allow_insecure_http,
                    repo_root: args.repo.clone(),
                })
                .map_err(|e| anyhow::anyhow!("{e}"))?;
            if let Some(ref p) = args.out {
                std::fs::write(p, &json_text)?;
            }
            println!("{json_text}");
        }
        AgentAction::MultiRoleFix(args) => {
            let level = parse_autonomy_level(&args.level).map_err(|e| anyhow::anyhow!("{e}"))?;
            let sandbox_mode =
                SandboxMode::parse(&args.sandbox).map_err(|e| anyhow::anyhow!("{e}"))?;
            let mut llm = resolve_cli_llm_options(
                &args.llm_provider,
                args.llm_base_url.as_deref(),
                args.llm_model.as_deref(),
                None,
                args.llm_api_key_env.as_deref(),
                60,
                0,
                0,
                args.allow_insecure_http,
            )
            .map_err(|e| anyhow::anyhow!("{e}"))?;
            let fast = omega_agent::resolve_cli_fast_tier_options(
                &args.fast_llm_provider,
                args.fast_llm_base_url.as_deref(),
                args.fast_llm_model.as_deref(),
                args.fast_llm_api_key_env.as_deref(),
                60,
                0,
                0,
                args.allow_insecure_http,
            )
            .map_err(|e| anyhow::anyhow!("{e}"))?;
            if let (Some(ref mut primary), Some(f)) = (&mut llm, fast) {
                primary.fast_tier = Some(f);
            }
            let report = omega_agent::run_multi_role_fix(
                &args.repo,
                &omega_agent::MultiRoleFixOptions {
                    objective: args.goal.clone(),
                    test_command: normalize_test_command(&args.test_cmd),
                    coder_max_turns: args.max_turns,
                    coder_max_writes: args.max_writes,
                    repo_subdir: args.repo_subdir.clone(),
                    max_tokens: args.max_tokens,
                    max_cost_micros: args.max_cost_micros,
                    base: RepoFixOptions {
                        level,
                        memory_path: None,
                        llm,
                        skip_verifier: false,
                        sandbox: SandboxConfig {
                            mode: sandbox_mode,
                            docker_image: args.sandbox_image.clone(),
                            ..SandboxConfig::default()
                        },
                    },
                    ..omega_agent::MultiRoleFixOptions::default()
                },
            )
            .map_err(|e| anyhow::anyhow!("{e}"))?;
            println!("{}", serde_json::to_string_pretty(&report)?);
        }
        AgentAction::CiAutofix(args) => {
            let event = omega_agent::CiAutofixEvent::load_from(&args.event_json)
                .map_err(|e| anyhow::anyhow!("{e}"))?;
            let sandbox_mode =
                SandboxMode::parse(&args.sandbox).map_err(|e| anyhow::anyhow!("{e}"))?;
            let llm = resolve_cli_llm_options(
                &args.llm_provider,
                args.llm_base_url.as_deref(),
                args.llm_model.as_deref(),
                None,
                args.llm_api_key_env.as_deref(),
                60,
                0,
                0,
                false,
            )
            .map_err(|e| anyhow::anyhow!("{e}"))?;
            let report = omega_agent::run_ci_autofix(
                &args.repo,
                &event,
                &omega_agent::CiAutofixOptions {
                    require_hard_sandbox: args.require_hard_sandbox,
                    confirm_pr_create: args.confirm_pr,
                    base: RepoFixOptions {
                        level: omega_core::AutonomyLevel::L2BoundedReversible,
                        memory_path: None,
                        llm,
                        skip_verifier: false,
                        sandbox: SandboxConfig {
                            mode: sandbox_mode,
                            docker_image: args.sandbox_image.clone(),
                            ..SandboxConfig::default()
                        },
                    },
                    ..omega_agent::CiAutofixOptions::default()
                },
            )
            .map_err(|e| anyhow::anyhow!("{e}"))?;
            println!("{}", serde_json::to_string_pretty(&report)?);
        }
        AgentAction::Fleet(args) => {
            use crate::cli::args::FleetSubAction;
            let store = std::sync::Arc::new(
                omega_agent::FleetJobStore::open(&args.store)
                    .map_err(|e| anyhow::anyhow!("{e}"))?,
            );
            match &args.action {
                FleetSubAction::Enqueue {
                    id,
                    repo,
                    goal,
                    test_cmd,
                    engine,
                    level,
                    priority,
                    max_turns,
                    sandbox,
                    max_tokens,
                    max_cost_micros,
                } => {
                    let spec = omega_agent::FleetJobSpec {
                        job_id: id.clone(),
                        repo_root: repo.clone(),
                        objective: goal.clone(),
                        test_command: normalize_test_command(test_cmd),
                        engine: omega_agent::FleetJobEngine::parse(engine)
                            .map_err(|e| anyhow::anyhow!("{e}"))?,
                        autonomy_level: parse_autonomy_level(level)
                            .map_err(|e| anyhow::anyhow!("{e}"))?,
                        priority: omega_agent::FleetJobPriority::parse(priority)
                            .map_err(|e| anyhow::anyhow!("{e}"))?,
                        max_turns: *max_turns,
                        max_tokens: *max_tokens,
                        max_cost_micros: *max_cost_micros,
                        sandbox_mode: sandbox.clone(),
                        max_retries: 1,
                    };
                    let rec = store.enqueue(spec).map_err(|e| anyhow::anyhow!("{e}"))?;
                    println!("{}", serde_json::to_string_pretty(&rec)?);
                }
                FleetSubAction::List => {
                    println!("{}", serde_json::to_string_pretty(&store.list())?);
                }
                FleetSubAction::Status { id } => {
                    if let Some(job_id) = id {
                        let rec = store
                            .get(job_id)
                            .ok_or_else(|| anyhow::anyhow!("fleet job '{job_id}' not found"))?;
                        println!("{}", serde_json::to_string_pretty(&rec)?);
                    } else {
                        println!("{}", serde_json::to_string_pretty(&store.summary())?);
                    }
                }
                FleetSubAction::Cancel { id, reason } => {
                    let rec = store
                        .cancel(id, reason)
                        .map_err(|e| anyhow::anyhow!("{e}"))?;
                    println!("{}", serde_json::to_string_pretty(&rec)?);
                }
                FleetSubAction::Recover => {
                    let recovered = store
                        .recover_interrupted_jobs()
                        .map_err(|e| anyhow::anyhow!("{e}"))?;
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&serde_json::json!({
                            "recovered_jobs": recovered,
                            "summary": store.summary(),
                        }))?
                    );
                }
                FleetSubAction::RunBatch {
                    max_concurrency,
                    max_fleet_tokens,
                    max_fleet_cost_micros,
                    llm_provider,
                    llm_base_url,
                    llm_model,
                    llm_api_key_env,
                    fast_llm_provider,
                    fast_llm_base_url,
                    fast_llm_model,
                    fast_llm_api_key_env,
                    allow_insecure_http,
                } => {
                    let mut llm = resolve_cli_llm_options(
                        llm_provider,
                        llm_base_url.as_deref(),
                        llm_model.as_deref(),
                        None,
                        llm_api_key_env.as_deref(),
                        60,
                        0,
                        0,
                        *allow_insecure_http,
                    )
                    .map_err(|e| anyhow::anyhow!("{e}"))?;
                    let fast = omega_agent::resolve_cli_fast_tier_options(
                        fast_llm_provider,
                        fast_llm_base_url.as_deref(),
                        fast_llm_model.as_deref(),
                        fast_llm_api_key_env.as_deref(),
                        60,
                        0,
                        0,
                        *allow_insecure_http,
                    )
                    .map_err(|e| anyhow::anyhow!("{e}"))?;
                    if let (Some(ref mut p), Some(f)) = (&mut llm, fast) {
                        p.fast_tier = Some(f);
                    }
                    let sched = omega_agent::FleetScheduler::new(
                        store,
                        omega_agent::FleetSchedulerConfig {
                            max_concurrency: *max_concurrency,
                            max_fleet_tokens: *max_fleet_tokens,
                            max_fleet_cost_micros: *max_fleet_cost_micros,
                            llm,
                        },
                    );
                    let rep = sched
                        .run_pending_batch(None)
                        .map_err(|e| anyhow::anyhow!("{e}"))?;
                    println!("{}", serde_json::to_string_pretty(&rep)?);
                }
            }
        }
        AgentAction::Federation(args) => {
            use crate::cli::args::FederationSubAction;
            let max_autonomy_level = match args.max_autonomy {
                Some(ref raw) => {
                    Some(parse_autonomy_level(raw).map_err(|e| anyhow::anyhow!("{e}"))?)
                }
                None => None,
            };
            let policy = omega_agent::FederatedGovernancePolicy {
                require_multi_role_audit: args.require_multi_role,
                require_hard_sandbox: args.require_hard_sandbox,
                max_autonomy_level,
                allow_insecure_http: args.allow_insecure_http,
                ..omega_agent::FederatedGovernancePolicy::default()
            };
            let registry = omega_agent::FederatedAgentRegistry::new(policy);
            registry
                .load_peers_file(&args.peers_file)
                .map_err(|e| anyhow::anyhow!("{e}"))?;
            match &args.action {
                FederationSubAction::AddPeer {
                    id,
                    url,
                    token_env,
                    priority,
                    timeout_secs,
                } => {
                    let rec = registry
                        .register_peer(omega_agent::FederatedPeerSpec {
                            peer_id: id.clone(),
                            base_url: url.clone(),
                            bearer_token_env: token_env.clone(),
                            timeout_secs: *timeout_secs,
                            allow_insecure_http: args.allow_insecure_http,
                            priority: *priority,
                        })
                        .map_err(|e| anyhow::anyhow!("{e}"))?;
                    registry
                        .save_peers_file(&args.peers_file)
                        .map_err(|e| anyhow::anyhow!("{e}"))?;
                    println!("{}", serde_json::to_string_pretty(&rec)?);
                }
                FederationSubAction::List => {
                    println!("{}", serde_json::to_string_pretty(&registry.list_peers())?);
                }
                FederationSubAction::Discover { id, url } => {
                    if let Some(one_shot_url) = url {
                        registry
                            .register_peer(omega_agent::FederatedPeerSpec {
                                peer_id: "adhoc-peer".into(),
                                base_url: one_shot_url.clone(),
                                bearer_token_env: None,
                                timeout_secs: 15,
                                allow_insecure_http: args.allow_insecure_http,
                                priority: 100,
                            })
                            .map_err(|e| anyhow::anyhow!("{e}"))?;
                        let rec = registry
                            .discover_peer("adhoc-peer")
                            .map_err(|e| anyhow::anyhow!("{e}"))?;
                        println!("{}", serde_json::to_string_pretty(&rec)?);
                    } else if let Some(peer_id) = id {
                        let rec = registry
                            .discover_peer(peer_id)
                            .map_err(|e| anyhow::anyhow!("{e}"))?;
                        println!("{}", serde_json::to_string_pretty(&rec)?);
                    } else {
                        let all = registry
                            .discover_all()
                            .map_err(|e| anyhow::anyhow!("{e}"))?;
                        println!("{}", serde_json::to_string_pretty(&all)?);
                    }
                }
                FederationSubAction::Dispatch {
                    task_id,
                    prompt,
                    skill,
                    peer,
                    session_id,
                    no_failover,
                } => {
                    let _ = registry
                        .discover_all()
                        .map_err(|e| anyhow::anyhow!("{e}"))?;
                    let report = registry
                        .dispatch_task(&omega_agent::FederatedDispatchRequest {
                            task_id: task_id.clone(),
                            skill_id: skill.clone(),
                            prompt: prompt.clone(),
                            session_id: session_id.clone(),
                            preferred_peer_id: peer.clone(),
                            allow_failover: !*no_failover,
                        })
                        .map_err(|e| anyhow::anyhow!("{e}"))?;
                    println!("{}", serde_json::to_string_pretty(&report)?);
                }
            }
        }
        AgentAction::TowerServe(args) => {
            let token = std::env::var(&args.token_env).map_err(|_| {
                anyhow::anyhow!("required bearer token env '{}' is not set", args.token_env)
            })?;
            let level = parse_autonomy_level(&args.level).map_err(|e| anyhow::anyhow!("{e}"))?;
            let llm = resolve_cli_llm_options(
                &args.llm_provider,
                args.llm_base_url.as_deref(),
                args.llm_model.as_deref(),
                None,
                args.llm_api_key_env.as_deref(),
                60,
                0,
                0,
                args.allow_insecure_http,
            )
            .map_err(|e| anyhow::anyhow!("{e}"))?;
            let mut cfg = omega_agent::TowerDaemonConfig::loopback(
                args.bind.clone(),
                token,
                args.fleet_store.clone(),
            );
            cfg.autonomy_level = level;
            cfg.peers_file = args.peers_file.clone();
            cfg.max_concurrency = args.max_concurrency;
            cfg.poll_interval_ms = args.poll_interval_ms;
            cfg.discover_interval_secs = args.discover_interval_secs;
            cfg.max_fleet_tokens = args.max_fleet_tokens;
            cfg.max_fleet_cost_micros = args.max_fleet_cost_micros;
            cfg.llm = llm;
            let mut handle =
                omega_agent::TowerDaemon::start(cfg).map_err(|e| anyhow::anyhow!("{e}"))?;
            let addr = handle.local_addr().to_string();
            let banner = serde_json::json!({
                "status": "listening",
                "mode": "tower_daemon_v81",
                "bind_addr": addr,
                "tower_url": format!("http://{addr}/tower"),
                "autonomy_level": level.as_str(),
                "fleet_store": args.fleet_store,
                "max_concurrency": args.max_concurrency,
                "routes": [
                    "GET /healthz",
                    "GET /.well-known/agent.json",
                    "GET /tower?refresh=<5..300>",
                    "GET /api/v8/tower/summary",
                    "GET /api/v8/tower/events?since=<seq>",
                    "GET /api/v8/fleet/jobs",
                    "POST /api/v8/fleet/enqueue",
                    "POST /api/v8/fleet/cancel",
                    "POST /api/v8/fleet/kill-switch",
                    "GET /api/v8/federation/peers",
                    "POST /api/v8/federation/peers",
                    "POST /a2a"
                ]
            });
            println!("{}", serde_json::to_string_pretty(&banner)?);
            if let Some(secs) = args.max_uptime_secs {
                std::thread::sleep(Duration::from_secs(secs));
                handle.shutdown();
            } else {
                loop {
                    std::thread::sleep(Duration::from_secs(3600));
                }
            }
        }
        AgentAction::Lsp { action } => {
            crate::cli::agent_v9::run_lsp_action(action.as_ref())
                .map_err(|e| anyhow::anyhow!("{e}"))?;
        }
        AgentAction::MemoryGraph { action } => {
            crate::cli::agent_v9::run_memory_graph_action(action.as_ref())
                .map_err(|e| anyhow::anyhow!("{e}"))?;
        }
        AgentAction::FleetAudit { action } => {
            crate::cli::agent_v9::run_fleet_audit_action(action.as_ref())
                .map_err(|e| anyhow::anyhow!("{e}"))?;
        }
        AgentAction::ControlPlane { action } => {
            crate::cli::agent_v10::run_control_plane_action(action.as_ref())
                .map_err(|e| anyhow::anyhow!("{e}"))?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use omega_agent::AutonomyDecision;

    #[test]
    fn converged_agent_autonomy_matches_v6_default_l2_invariants() {
        let level = parse_autonomy_level("l2_bounded_reversible").expect("parse l2");
        let write_tier = parse_risk_tier("reversible_write").expect("parse reversible_write");
        let destructive = parse_risk_tier("destructive").expect("parse destructive");
        assert_eq!(
            evaluate_autonomy(level, write_tier, "repo/src/lib.rs", true, false, false),
            AutonomyDecision::Allow
        );
        assert!(matches!(
            evaluate_autonomy(level, destructive, "repo/main", true, true, false),
            AutonomyDecision::RequireHitl { .. }
        ));
    }
}
