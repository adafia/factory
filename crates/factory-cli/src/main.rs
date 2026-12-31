use std::io::{self, Read, Write};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand};
use factory_core::{
    CleanOptions, CleanReport, FactoryEngine, FactoryEvent, GlobalCleanOptions, GlobalCleanReport,
    InitOptions, IntakePlan, QaAnswer, StorageMode, UpdateOptions, UpdateReport, UpdateStatus,
    WorkSpec, analyze_story, clean_global, cleanup_stale_old_binary, commit_intake_plan,
    discover_repo_root, run_doctor, run_update, synthesize_plan,
};

#[derive(Debug, Parser)]
#[command(
    name = "factory",
    version,
    about = "Local-first agentic software factory"
)]
struct Cli {
    /// Path inside the target git repository (defaults to current directory)
    #[arg(long, global = true)]
    repo: Option<PathBuf>,

    #[command(subcommand)]
    command: Commands,
}

#[derive(Debug, Subcommand)]
enum Commands {
    /// Initialize factory for a git repository (private zero-footprint mode by default)
    Init {
        /// Write `factory.toml` into the repository root for team-shared configuration
        #[arg(long)]
        shared: bool,

        /// Re-detect project stack and append newly discovered verification checks
        #[arg(long)]
        refresh: bool,

        /// Explicitly select the default worker profile (e.g. agy, claude, codex, gemini)
        #[arg(long)]
        worker: Option<String>,

        /// Skip running `factory doctor` automatically after initialization
        #[arg(long)]
        no_doctor: bool,

        /// Overwrite existing factory.toml
        #[arg(long)]
        force: bool,
    },

    /// Turn a raw user story (file, inline prompt, or `-` for stdin) into specs + holdout tests
    Intake {
        /// Path to a user story file, inline story text, or `-` to read from stdin
        story: String,

        /// Skip interactive Q&A and confirmation (accept defaults and enqueue automatically)
        #[arg(short = 'y', long)]
        yes: bool,

        /// Immediately run the enqueued task(s) after intake sign-off
        #[arg(long)]
        run: bool,

        /// Override worker profile for intake and generated tasks
        #[arg(long)]
        worker: Option<String>,

        /// Skip the human approval gate on generated tasks
        #[arg(long)]
        auto_approve: bool,

        /// Suppress live lifecycle progress lines when combined with --run
        #[arg(short = 'q', long)]
        quiet: bool,
    },

    /// Enqueue a work item from a spec file or inline flags
    Add {
        /// Path to a Markdown (with --- YAML frontmatter), YAML, or TOML spec file
        spec: Option<PathBuf>,

        /// Explicit task ID
        #[arg(long)]
        id: Option<String>,

        /// Task title (required when no spec file is provided)
        #[arg(long)]
        title: Option<String>,

        /// Task description / prompt
        #[arg(long)]
        prompt: Option<String>,

        /// Acceptance criteria (may be repeated)
        #[arg(long = "criteria")]
        criteria: Vec<String>,

        /// Task IDs this work item depends on (may be repeated)
        #[arg(long = "depends-on")]
        depends_on: Vec<String>,

        /// Override worker profile (e.g. claude, codex, gemini)
        #[arg(long)]
        worker: Option<String>,

        /// Override max verification attempts
        #[arg(long)]
        max_attempts: Option<u32>,

        /// Skip the human approval gate for this task
        #[arg(long)]
        auto_approve: bool,
    },

    /// Run a single task or drain all runnable tasks in the queue
    Run {
        /// Specific task ID to run (omit to drain the queue)
        id: Option<String>,

        /// Maximum concurrent tasks when draining the queue
        #[arg(short = 'j', long)]
        concurrency: Option<usize>,

        /// Suppress live lifecycle progress lines on stderr
        #[arg(short = 'q', long)]
        quiet: bool,
    },

    /// Run the orchestrator as a continuous daemon loop
    Watch {
        /// Maximum concurrent tasks
        #[arg(short = 'j', long)]
        concurrency: Option<usize>,

        /// Queue polling interval in milliseconds
        #[arg(long)]
        poll_ms: Option<u64>,

        /// Suppress live lifecycle progress lines on stderr
        #[arg(short = 'q', long)]
        quiet: bool,
    },

    /// Show status of all tasks in the factory queue
    Status {
        /// Output JSON instead of a table
        #[arg(long)]
        json: bool,
    },

    /// Show detailed metadata, attempts, and events for a task
    Inspect { id: String },

    /// View worker/verifier logs and event traces for a task
    Logs {
        id: String,

        /// Specific attempt number (defaults to latest)
        #[arg(long)]
        attempt: Option<u32>,

        /// Show only structured event log
        #[arg(long)]
        events: bool,
    },

    /// Show the candidate git diff for a task
    Diff { id: String },

    /// Approve a task waiting at the human gate and integrate it
    Approve { id: String },

    /// Reject a task waiting at the human gate and send feedback back to the worker
    Reject {
        id: String,

        #[arg(long, short = 'f')]
        feedback: String,
    },

    /// Re-queue a failed task for another attempt
    Retry { id: String },

    /// Cancel a task and clean up its worktree
    Cancel { id: String },

    /// Run preflight diagnostics on the repository and local environment
    Doctor {
        /// Output diagnostic report as JSON
        #[arg(long)]
        json: bool,
    },

    /// Safely remove orphaned or terminal worktrees and optionally old logs
    Clean {
        /// Show what would be removed without deleting anything
        #[arg(long)]
        dry_run: bool,

        /// Also remove log directories for done, cancelled, or unknown tasks
        #[arg(long)]
        all_logs: bool,

        /// Inspect and clean all repositories tracked in your global data/cache directories
        #[arg(long)]
        global: bool,

        /// With --global, remove data and cache directories for deleted/missing repositories
        #[arg(long)]
        prune_missing: bool,

        /// Output cleanup report as JSON
        #[arg(long)]
        json: bool,
    },

    /// Check for or install a newer release of `factory` and clean up the old binary
    Update {
        /// Check for updates without downloading or installing
        #[arg(long)]
        check: bool,

        /// Include pre-releases (e.g. alpha/beta); enabled automatically on pre-release builds
        #[arg(long)]
        pre: bool,

        /// Install a specific release tag (e.g. v0.1.0-alpha.2)
        #[arg(long)]
        version: Option<String>,

        /// Reinstall even if already on the target version
        #[arg(long)]
        force: bool,

        /// Output update report as JSON
        #[arg(long)]
        json: bool,
    },
}

#[tokio::main]
async fn main() -> ExitCode {
    // Best-effort cleanup of any `.old` binary left behind by a previous self-update (e.g. Windows)
    let _ = cleanup_stale_old_binary();

    match run().await {
        Ok(code) => code,
        Err(err) => {
            eprintln!("Error: {err:?}");
            ExitCode::FAILURE
        }
    }
}

async fn run() -> Result<ExitCode> {
    let cli = Cli::parse();

    if let Commands::Update {
        check,
        pre,
        version,
        force,
        json,
    } = cli.command
    {
        let opts = UpdateOptions {
            check_only: check,
            include_prereleases: pre,
            target_version: version,
            force,
            ..Default::default()
        };
        let report = run_update(opts).await?;
        if json {
            println!("{}", serde_json::to_string_pretty(&report)?);
        } else {
            print_update_report(&report);
        }
        return Ok(ExitCode::SUCCESS);
    }

    if let Commands::Clean {
        dry_run,
        all_logs,
        global: true,
        prune_missing,
        json,
    } = cli.command
    {
        let report = clean_global(GlobalCleanOptions {
            dry_run,
            all_logs,
            prune_missing,
        })
        .await?;
        if json {
            println!("{}", serde_json::to_string_pretty(&report)?);
        } else {
            print_global_clean_report(&report);
        }
        return Ok(ExitCode::SUCCESS);
    }

    let start_dir = match cli.repo {
        Some(p) => p,
        None => std::env::current_dir()?,
    };

    if let Commands::Doctor { json } = cli.command {
        let target_root = discover_repo_root(&start_dir).unwrap_or(start_dir);
        let report = run_doctor(&target_root).await;
        if json {
            println!("{}", serde_json::to_string_pretty(&report)?);
        } else {
            println!("Factory Doctor: {}\n", report.repo_root.display());
            for check in &report.checks {
                println!(
                    "  [{:<4}] {:<20} {}",
                    check.status.label(),
                    check.name,
                    check.details
                );
            }
            println!(
                "\nSummary: {} passed, {} warnings, {} failed ({})",
                report.pass_count(),
                report.warn_count(),
                report.fail_count(),
                if report.passed { "PASS" } else { "FAIL" }
            );
        }
        return Ok(if report.passed {
            ExitCode::SUCCESS
        } else {
            ExitCode::FAILURE
        });
    }

    let repo_root = discover_repo_root(&start_dir)
        .with_context(|| format!("failed to locate git repo from {}", start_dir.display()))?;

    match cli.command {
        Commands::Init {
            shared,
            refresh,
            worker,
            no_doctor,
            force,
        } => {
            let mode = if shared {
                StorageMode::Shared
            } else {
                StorageMode::Private
            };
            let summary = FactoryEngine::init_repo_smart(
                &repo_root,
                InitOptions {
                    mode,
                    force,
                    refresh,
                    worker,
                },
            )
            .await?;

            if summary.refreshed {
                println!(
                    "Refreshed software factory [{} mode] at {}",
                    summary.paths.mode.as_str(),
                    summary.paths.config_path.display()
                );
            } else {
                println!(
                    "Initialized software factory [{} mode] at {}",
                    summary.paths.mode.as_str(),
                    summary.paths.config_path.display()
                );
                println!("  Data dir:  {}", summary.paths.data_dir.display());
                println!("  Cache dir: {}", summary.paths.cache_dir.display());
                if summary.paths.mode == StorageMode::Private {
                    println!("  Repo files modified: 0 (zero-footprint private mode)");
                }
            }

            if summary.detected_workers.is_empty() {
                println!(
                    "  Worker:    {} (no supported coding CLI found on PATH yet)",
                    summary.selected_worker
                );
            } else {
                println!(
                    "  Worker:    {} (detected on PATH: {})",
                    summary.selected_worker,
                    summary.detected_workers.join(", ")
                );
            }

            if summary.detected_stacks.is_empty() {
                println!("  Stack:     none detected (greenfield or custom stack)");
            } else {
                println!("  Stack:     {}", summary.detected_stacks.join(", "));
            }

            if summary.added_checks.is_empty() {
                if summary.refreshed {
                    println!("  Checks:    no new verification checks to add");
                }
            } else {
                println!("  Checks added ({}):", summary.added_checks.len());
                for c in &summary.added_checks {
                    println!("    - {}: `{}`", c.name, c.command);
                }
            }

            if !summary.has_commits {
                println!(
                    "\nNote: this repository has no commits yet. Create an initial commit before running tasks:\n  git commit --allow-empty -m \"chore: initial commit\""
                );
            }

            if !no_doctor {
                println!();
                let report = run_doctor(&repo_root).await;
                println!("Preflight check (factory doctor):");
                for check in &report.checks {
                    println!(
                        "  [{:<4}] {:<20} {}",
                        check.status.label(),
                        check.name,
                        check.details
                    );
                }
            }
        }

        Commands::Intake {
            story,
            yes,
            run: run_after,
            worker,
            auto_approve,
            quiet,
        } => {
            let story_text = load_story_input(&story)?;
            let engine = attach_progress_listener(FactoryEngine::open(repo_root)?, quiet);

            eprintln!("Analyzing user story against repository...");
            let triage = analyze_story(&engine, &story_text, worker.as_deref()).await?;
            if !triage.summary.trim().is_empty() {
                println!("Story summary: {}", triage.summary.trim());
            }

            let mut answers: Vec<QaAnswer> = Vec::new();
            if !triage.questions.is_empty() {
                if yes {
                    for q in &triage.questions {
                        if let Some(default) = &q.default_answer {
                            answers.push(QaAnswer {
                                question: q.question.clone(),
                                answer: default.clone(),
                            });
                        }
                    }
                } else {
                    println!(
                        "\nClarifying questions ({} — press Enter to accept default):",
                        triage.questions.len()
                    );
                    for (idx, q) in triage.questions.iter().enumerate() {
                        println!("\n{}. {}", idx + 1, q.question);
                        if let Some(reason) = &q.reason
                            && !reason.trim().is_empty()
                        {
                            println!("   Why: {}", reason.trim());
                        }
                        let prompt_label = match &q.default_answer {
                            Some(def) => format!("   Answer [{def}]: "),
                            None => "   Answer: ".to_string(),
                        };
                        let raw = prompt_line(&prompt_label)?;
                        let chosen = if raw.trim().is_empty() {
                            q.default_answer.clone().unwrap_or_default()
                        } else {
                            raw.trim().to_string()
                        };
                        if !chosen.is_empty() {
                            answers.push(QaAnswer {
                                question: q.question.clone(),
                                answer: chosen,
                            });
                        }
                    }
                }
            }

            let mut revision_feedback: Option<String> = None;
            let mut should_run_now = run_after;
            let plan = loop {
                eprintln!("\nSynthesizing tasks, acceptance criteria, and holdout tests...");
                let draft = match synthesize_plan(
                    &engine,
                    &story_text,
                    &answers,
                    revision_feedback.as_deref(),
                    worker.as_deref(),
                )
                .await
                {
                    Ok(draft) => draft,
                    Err(err) => {
                        if yes {
                            return Err(err.into());
                        }
                        eprintln!("\nSynthesis failed: {err}");
                        if !answers.is_empty() {
                            eprintln!(
                                "Your {} clarifying answer(s) have been preserved.",
                                answers.len()
                            );
                        }
                        loop {
                            let choice = prompt_line(
                                "\nAction: [r]etry synthesis, [f]eedback & retry, [c]ancel: ",
                            )?;
                            match choice.trim().to_ascii_lowercase().as_str() {
                                "" | "r" | "retry" => break,
                                "f" | "feedback" => {
                                    let fb = prompt_line("Revision feedback: ")?;
                                    revision_feedback = Some(fb);
                                    break;
                                }
                                "c" | "cancel" => {
                                    println!("Intake cancelled; nothing was queued.");
                                    return Ok(ExitCode::SUCCESS);
                                }
                                other => {
                                    println!(
                                        "Unrecognized choice `{other}`; please choose r, f, or c."
                                    );
                                }
                            }
                        }
                        continue;
                    }
                };

                print_intake_plan(&draft);

                if yes {
                    break draft;
                }

                enum DraftAction {
                    Approve,
                    RunNow,
                    Revise(String),
                    Cancel,
                }

                let action = loop {
                    let choice = prompt_line(
                        "\nAction: [a]pprove & queue, [r]un now, [f]eedback to revise, [c]ancel: ",
                    )?;
                    match choice.trim().to_ascii_lowercase().as_str() {
                        "" | "a" | "approve" => break DraftAction::Approve,
                        "r" | "run" => break DraftAction::RunNow,
                        "f" | "feedback" => {
                            let fb = prompt_line("Revision feedback: ")?;
                            break DraftAction::Revise(fb);
                        }
                        "c" | "cancel" => break DraftAction::Cancel,
                        other => {
                            println!("Unrecognized choice `{other}`; please choose a, r, f, or c.");
                        }
                    }
                };

                match action {
                    DraftAction::Approve => break draft,
                    DraftAction::RunNow => {
                        should_run_now = true;
                        break draft;
                    }
                    DraftAction::Revise(fb) => {
                        revision_feedback = Some(fb);
                    }
                    DraftAction::Cancel => {
                        println!("Intake cancelled; nothing was queued.");
                        return Ok(ExitCode::SUCCESS);
                    }
                }
            };

            let committed = commit_intake_plan(&engine, &plan, worker.as_deref(), auto_approve)?;
            println!("\nQueued {} task(s):", committed.items.len());
            for item in &committed.items {
                println!("  - `{}`: {}", item.id, item.title);
            }
            if !committed.holdout_files.is_empty() {
                println!(
                    "Generated {} hidden holdout file(s):",
                    committed.holdout_files.len()
                );
                for hf in &committed.holdout_files {
                    println!("  - {}", hf.display());
                }
            }

            if should_run_now {
                println!("\nRunning queued tasks...");
                let conc = engine.config().factory.concurrency;
                let results = engine.drain_queue(conc).await?;
                for item in results {
                    println!(
                        "  {:<28} {:<18} attempts={}/{}",
                        item.id, item.status, item.current_attempt, item.max_attempts
                    );
                }
            }
        }

        Commands::Add {
            spec,
            id,
            title,
            prompt,
            criteria,
            depends_on,
            worker,
            max_attempts,
            auto_approve,
        } => {
            let engine = FactoryEngine::open(repo_root)?;
            let mut title = title;
            let mut work_spec = if let Some(path) = spec {
                WorkSpec::from_file(&path)
                    .with_context(|| format!("failed to parse spec {}", path.display()))?
            } else {
                let title = title
                    .take()
                    .context("either a spec file or --title must be provided")?;
                WorkSpec {
                    id: None,
                    title,
                    description: String::new(),
                    acceptance_criteria: vec![],
                    base_branch: None,
                    worker: None,
                    depends_on: vec![],
                    max_attempts: None,
                    timeout_secs: None,
                    require_approval: None,
                    holdout_checks: vec![],
                }
            };

            if let Some(id) = id {
                work_spec.id = Some(id);
            }
            if let Some(title) = title {
                work_spec.title = title;
            }
            if let Some(prompt) = prompt {
                work_spec.description = prompt;
            }
            if !criteria.is_empty() {
                work_spec.acceptance_criteria.extend(criteria);
            }
            if !depends_on.is_empty() {
                work_spec.depends_on.extend(depends_on);
            }
            if let Some(worker) = worker {
                work_spec.worker = Some(worker);
            }
            if let Some(max_attempts) = max_attempts {
                work_spec.max_attempts = Some(max_attempts);
            }
            if auto_approve {
                work_spec.require_approval = Some(false);
            }

            let item = engine.enqueue(work_spec)?;
            println!("Queued task `{}`: {}", item.id, item.title);
        }

        Commands::Run {
            id,
            concurrency,
            quiet,
        } => {
            let engine = attach_progress_listener(FactoryEngine::open(repo_root)?, quiet);
            if let Some(task_id) = id {
                let item = engine.run_task(&task_id).await?;
                println!(
                    "Task `{}` finished with status: {} (attempts: {}/{})",
                    item.id, item.status, item.current_attempt, item.max_attempts
                );
            } else {
                let conc = concurrency.unwrap_or(engine.config().factory.concurrency);
                let results = engine.drain_queue(conc).await?;
                if results.is_empty() {
                    println!("No runnable tasks in queue.");
                } else {
                    for item in results {
                        println!(
                            "  {:<28} {:<18} attempts={}/{}",
                            item.id, item.status, item.current_attempt, item.max_attempts
                        );
                    }
                }
            }
        }

        Commands::Watch {
            concurrency,
            poll_ms,
            quiet,
        } => {
            let engine = attach_progress_listener(FactoryEngine::open(repo_root)?, quiet);
            let conc = concurrency.unwrap_or(engine.config().factory.concurrency);
            let poll =
                Duration::from_millis(poll_ms.unwrap_or(engine.config().factory.poll_interval_ms));
            println!(
                "Watching factory queue in {} (concurrency={}, poll={}ms). Press Ctrl-C to stop.",
                engine.repo_root().display(),
                conc,
                poll.as_millis()
            );
            engine
                .watch(conc, poll, async {
                    let _ = tokio::signal::ctrl_c().await;
                    println!("\nShutting down gracefully...");
                })
                .await?;
        }

        Commands::Status { json } => {
            let engine = FactoryEngine::open(repo_root)?;
            let tasks = engine.list_tasks()?;
            if json {
                println!("{}", serde_json::to_string_pretty(&tasks)?);
                return Ok(ExitCode::SUCCESS);
            }
            if tasks.is_empty() {
                println!("No tasks in queue. Add one with `factory add`.");
                return Ok(ExitCode::SUCCESS);
            }
            println!(
                "{:<28} {:<18} {:<10} {:<10} TITLE",
                "ID", "STATUS", "ATTEMPTS", "WORKER"
            );
            println!("{}", "-".repeat(92));
            for t in tasks {
                let worker = t
                    .worker
                    .as_deref()
                    .unwrap_or(&engine.config().worker.default);
                println!(
                    "{:<28} {:<18} {:<10} {:<10} {}",
                    t.id,
                    t.status.as_str(),
                    format!("{}/{}", t.current_attempt, t.max_attempts),
                    worker,
                    t.title
                );
            }
        }

        Commands::Inspect { id } => {
            let engine = FactoryEngine::open(repo_root)?;
            let task = engine.get_task(&id)?;
            let attempts = engine.list_attempts(&id)?;
            let events = engine.list_events(&id)?;

            println!("Task:        {}", task.id);
            println!("Title:       {}", task.title);
            println!("Status:      {}", task.status);
            println!("Base branch: {}", task.base_branch);
            println!(
                "Branch:      {}",
                task.branch_name.as_deref().unwrap_or("-")
            );
            println!(
                "Worktree:    {}",
                task.worktree_path
                    .as_ref()
                    .map(|p| p.display().to_string())
                    .unwrap_or_else(|| "-".to_string())
            );
            println!(
                "Attempts:    {}/{}",
                task.current_attempt, task.max_attempts
            );
            if !task.depends_on.is_empty() {
                println!("Depends on:  {}", task.depends_on.join(", "));
            }
            if !task.acceptance_criteria.is_empty() {
                println!("\nAcceptance Criteria:");
                for c in &task.acceptance_criteria {
                    println!("  - {c}");
                }
            }
            if let Some(fb) = &task.last_feedback {
                println!("\nLast Feedback:\n{fb}");
            }
            if !attempts.is_empty() {
                println!("\nAttempts:");
                for a in attempts {
                    println!(
                        "  #{} [{}] worker={} exit={:?} summary={}",
                        a.attempt_num,
                        a.status,
                        a.worker_name,
                        a.worker_exit_code,
                        a.summary.as_deref().unwrap_or("-")
                    );
                }
            }
            if !events.is_empty() {
                println!("\nRecent Events:");
                for ev in events.iter().rev().take(10).rev() {
                    println!(
                        "  [{}] {}: {}",
                        ev.created_at.format("%H:%M:%S"),
                        ev.event_type,
                        ev.message
                    );
                }
            }
        }

        Commands::Logs {
            id,
            attempt,
            events,
        } => {
            let engine = FactoryEngine::open(repo_root)?;
            let evs = engine.list_events(&id)?;
            if events {
                for ev in evs {
                    println!(
                        "[{}] attempt={:?} {}: {}",
                        ev.created_at.to_rfc3339(),
                        ev.attempt_num,
                        ev.event_type,
                        ev.message
                    );
                }
                return Ok(ExitCode::SUCCESS);
            }

            let attempts = engine.list_attempts(&id)?;
            if attempts.is_empty() {
                bail!("no attempts recorded yet for task `{id}`");
            }
            let selected = match attempt {
                Some(n) => attempts
                    .into_iter()
                    .find(|a| a.attempt_num == n)
                    .with_context(|| format!("attempt #{n} not found for task `{id}`"))?,
                None => attempts.into_iter().last().unwrap(),
            };

            println!(
                "=== Task `{id}` Attempt #{} (worker={}, status={}) ===",
                selected.attempt_num, selected.worker_name, selected.status
            );
            if let Some(path) = selected.log_path {
                if path.exists() {
                    println!("{}", std::fs::read_to_string(&path)?);
                } else {
                    println!("(log file {} not found)", path.display());
                }
            }
            if let Some(report) = selected.verification {
                println!("=== Verification Report (passed={}) ===", report.passed);
                for r in report.results {
                    println!(
                        "  [{:?}] {} -> {} ({}ms)",
                        r.tier,
                        r.name,
                        if r.passed { "PASS" } else { "FAIL" },
                        r.duration_ms
                    );
                    if !r.passed {
                        if !r.stdout.trim().is_empty() {
                            println!("    stdout: {}", r.stdout.trim());
                        }
                        if !r.stderr.trim().is_empty() {
                            println!("    stderr: {}", r.stderr.trim());
                        }
                    }
                }
            }
        }

        Commands::Diff { id } => {
            let engine = FactoryEngine::open(repo_root)?;
            let diff = engine.diff(&id).await?;
            if diff.trim().is_empty() {
                println!("(no diff)");
            } else {
                print!("{diff}");
            }
        }

        Commands::Approve { id } => {
            let engine = FactoryEngine::open(repo_root)?;
            let item = engine.approve(&id).await?;
            println!("Approved task `{}` -> status: {}", item.id, item.status);
        }

        Commands::Reject { id, feedback } => {
            let engine = FactoryEngine::open(repo_root)?;
            let item = engine.reject(&id, &feedback)?;
            println!(
                "Rejected task `{}` -> status: {} (re-queued with feedback)",
                item.id, item.status
            );
        }

        Commands::Retry { id } => {
            let engine = FactoryEngine::open(repo_root)?;
            let item = engine.retry(&id)?;
            println!("Re-queued task `{}` -> status: {}", item.id, item.status);
        }

        Commands::Cancel { id } => {
            let engine = FactoryEngine::open(repo_root)?;
            let item = engine.cancel(&id).await?;
            println!("Cancelled task `{}` -> status: {}", item.id, item.status);
        }

        Commands::Clean {
            dry_run,
            all_logs,
            global: false,
            prune_missing: _,
            json,
        } => {
            let engine = FactoryEngine::open(repo_root)?;
            let report = engine.clean(CleanOptions { dry_run, all_logs }).await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&report)?);
            } else {
                print_clean_report(&report);
            }
        }

        Commands::Clean { global: true, .. }
        | Commands::Doctor { .. }
        | Commands::Update { .. } => {
            unreachable!("handled before repo discovery")
        }
    }

    Ok(ExitCode::SUCCESS)
}

fn print_update_report(report: &UpdateReport) {
    match report.status {
        UpdateStatus::UpToDate => {
            println!(
                "factory {} is already up to date (latest: {}).",
                report.current_version, report.target_version
            );
        }
        UpdateStatus::UpdateAvailable => {
            println!(
                "Update available: {} -> {} ({})",
                report.current_version, report.target_version, report.tag_name
            );
            println!("Run `factory update` to install.");
        }
        UpdateStatus::Updated => {
            println!(
                "Updated factory: {} -> {} ({})",
                report.current_version, report.target_version, report.tag_name
            );
            if let Some(exe) = &report.exe_path {
                println!("Installed at: {}", exe.display());
            }
            if report.cleaned_old_binary {
                println!("Cleaned up previous binary.");
            } else if let Some(pending) = &report.pending_old_cleanup {
                println!(
                    "Previous binary moved to {} and will be removed automatically on next run.",
                    pending.display()
                );
            }
        }
    }
}

fn format_progress_line(event: &FactoryEvent) -> String {
    format!(
        "[{}] [{}] {}: {}",
        event.created_at.format("%H:%M:%S"),
        event.task_id,
        event.event_type,
        event.message
    )
}

fn attach_progress_listener(engine: FactoryEngine, quiet: bool) -> FactoryEngine {
    if quiet {
        return engine;
    }
    engine.with_event_listener(Arc::new(|event| {
        eprintln!("{}", format_progress_line(event));
    }))
}

fn print_clean_report(report: &CleanReport) {
    let verb = if report.dry_run {
        "Would remove"
    } else {
        "Removed"
    };
    let header = if report.dry_run {
        "Factory Clean (dry run)"
    } else {
        "Factory Clean"
    };
    println!("{header}:");

    if !report.removed_worktrees.is_empty() {
        println!("  {verb} worktrees ({}):", report.removed_worktrees.len());
        for p in &report.removed_worktrees {
            println!("    - {}", p.display());
        }
    }

    if !report.removed_logs.is_empty() {
        println!("  {verb} logs ({}):", report.removed_logs.len());
        for p in &report.removed_logs {
            println!("    - {}", p.display());
        }
    }

    if !report.skipped_active.is_empty() {
        println!(
            "  Skipped active/failed tasks ({}): {}",
            report.skipped_active.len(),
            report.skipped_active.join(", ")
        );
    }

    if report.removed_worktrees.is_empty()
        && report.removed_logs.is_empty()
        && report.skipped_active.is_empty()
    {
        println!("  Nothing to clean.");
    } else {
        let action = if report.dry_run {
            "would be removed"
        } else {
            "removed"
        };
        println!(
            "Summary: {} worktree(s) and {} log dir(s) {action}, {} active/failed task(s) skipped.",
            report.removed_worktrees.len(),
            report.removed_logs.len(),
            report.skipped_active.len(),
        );
    }
}

fn print_global_clean_report(report: &GlobalCleanReport) {
    let header = if report.dry_run {
        "Factory Global Clean (dry run)"
    } else {
        "Factory Global Clean"
    };
    println!("{header}:");
    println!("  Data root:  {}", report.data_root.display());
    println!("  Cache root: {}", report.cache_root.display());

    if report.repos.is_empty() {
        println!("\n  No tracked repositories found.");
        return;
    }

    println!();
    for repo in &report.repos {
        let status = if repo.pruned_repo {
            if report.dry_run {
                " [missing - would prune]"
            } else {
                " [missing - pruned]"
            }
        } else if repo.missing {
            " [missing - pass --prune-missing to remove]"
        } else {
            ""
        };
        let path_display = repo
            .repo_root
            .as_ref()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| "<unknown>".to_string());
        println!(
            "  {} ({}){status}\n    data={}, worktrees={}, logs={}, reclaimed={}",
            repo.repo_key,
            path_display,
            format_bytes(repo.data_bytes),
            format_bytes(repo.worktrees_bytes),
            format_bytes(repo.logs_bytes),
            format_bytes(repo.reclaimed_bytes),
        );
    }

    let action = if report.dry_run {
        "would be reclaimed"
    } else {
        "reclaimed"
    };
    println!(
        "\nTotal: {} repo(s), data={}, cache={}, {} {action}.",
        report.repos.len(),
        format_bytes(report.total_data_bytes),
        format_bytes(report.total_cache_bytes),
        format_bytes(report.total_reclaimed_bytes),
    );
}

fn load_story_input(raw: &str) -> Result<String> {
    if raw == "-" {
        let mut buf = String::new();
        io::stdin().read_to_string(&mut buf)?;
        if buf.trim().is_empty() {
            bail!("received empty user story from stdin");
        }
        return Ok(buf);
    }
    let as_path = PathBuf::from(raw);
    if as_path.is_file() {
        let content = std::fs::read_to_string(&as_path)
            .with_context(|| format!("failed to read story file {}", as_path.display()))?;
        if content.trim().is_empty() {
            bail!("story file {} is empty", as_path.display());
        }
        return Ok(content);
    }
    if raw.trim().is_empty() {
        bail!("user story must not be empty");
    }
    Ok(raw.to_string())
}

fn prompt_line(label: &str) -> Result<String> {
    print!("{label}");
    io::stdout().flush()?;
    let mut line = String::new();
    io::stdin().read_line(&mut line)?;
    Ok(line)
}

fn print_intake_plan(plan: &IntakePlan) {
    println!("\n=== Proposed Factory Plan ===");
    if !plan.summary.trim().is_empty() {
        println!("Summary: {}\n", plan.summary.trim());
    }
    for (idx, task) in plan.tasks.iter().enumerate() {
        println!("{}. `{}` — {}", idx + 1, task.id, task.title);
        if !task.depends_on.is_empty() {
            println!("   Depends on: {}", task.depends_on.join(", "));
        }
        if !task.acceptance_criteria.is_empty() {
            println!("   Acceptance criteria:");
            for c in &task.acceptance_criteria {
                println!("     - {c}");
            }
        }
        if !task.holdout_files.is_empty() {
            println!("   Hidden holdout files:");
            for hf in &task.holdout_files {
                match &hf.mount_to {
                    Some(target) => println!(
                        "     - {} (mounted to `{target}` during verification)",
                        hf.filename
                    ),
                    None => println!("     - {}", hf.filename),
                }
            }
        }
        if !task.holdout_checks.is_empty() {
            println!("   Holdout checks:");
            for hc in &task.holdout_checks {
                println!("     - `{}`: `{}`", hc.name, hc.command);
            }
        }
    }
}

fn format_bytes(bytes: u64) -> String {
    const KIB: f64 = 1024.0;
    const MIB: f64 = 1024.0 * 1024.0;
    const GIB: f64 = 1024.0 * 1024.0 * 1024.0;
    let b = bytes as f64;
    if b >= GIB {
        format!("{:.1} GiB", b / GIB)
    } else if b >= MIB {
        format!("{:.1} MiB", b / MIB)
    } else if b >= KIB {
        format!("{:.1} KiB", b / KIB)
    } else {
        format!("{bytes} B")
    }
}
