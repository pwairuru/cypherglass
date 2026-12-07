//! CypherGlass scheduler binary.
//!
//! Chart alert evaluation lives here, not in the API process, so ingest and
//! evaluation can be deployed and scaled independently.

use backend_rs::{charts::alerts, db::pg_pool, ChClient, Settings};
use chrono::NaiveDate;
use std::time::Duration;

mod ch;
mod endpoints;
mod jobs;
mod parse;
mod schedule;

use crate::endpoints::Endpoints;
use crate::schedule::{JobCtx, JobOutcome};

/// Scheduler command line.
#[derive(Debug, PartialEq)]
enum Cli {
    /// Run the alerts loop plus one staggered task per ingest job.
    Serve,
    /// Run a single job once; unknown names are accepted here and fail at dispatch.
    RunOnce { job: String, day: Option<NaiveDate> },
    /// Run every ingest job once, in schedule-table order.
    RunAllOnce,
    /// Print the ingest job table.
    ListJobs,
    /// Print usage.
    Help,
}

fn usage() -> &'static str {
    "Usage: scheduler [serve] | run-once <job> [--day YYYY-MM-DD] | run-all-once | --list-jobs | --help"
}

/// Parse argv (including the program name at index 0) into a [`Cli`].
fn parse_cli(args: &[String]) -> Result<Cli, String> {
    let mut rest: Vec<&str> = args.iter().skip(1).map(String::as_str).collect();
    if rest.is_empty() {
        return Ok(Cli::Serve);
    }
    match rest.remove(0) {
        "serve" => {
            if let Some(extra) = rest.into_iter().next() {
                Err(format!("unexpected argument for serve: {}", extra))
            } else {
                Ok(Cli::Serve)
            }
        }
        "run-once" => {
            let job = rest
                .iter()
                .position(|a| !a.starts_with('-'))
                .map(|i| rest.remove(i))
                .ok_or_else(|| "run-once requires a <job> name".to_string())?;
            let mut day: Option<NaiveDate> = None;
            let mut i = 0;
            while i < rest.len() {
                match rest[i] {
                    "--day" => {
                        let raw = rest.get(i + 1).ok_or_else(|| {
                            "missing value for --day (expected date format YYYY-MM-DD)".to_string()
                        })?;
                        day = Some(NaiveDate::parse_from_str(raw, "%Y-%m-%d").map_err(|_| {
                            format!("invalid --day '{}': expected date format YYYY-MM-DD", raw)
                        })?);
                        i += 2;
                    }
                    other => return Err(format!("unexpected argument for run-once: {}", other)),
                }
            }
            Ok(Cli::RunOnce {
                job: job.to_string(),
                day,
            })
        }
        "run-all-once" => {
            if let Some(extra) = rest.into_iter().next() {
                Err(format!("unexpected argument for run-all-once: {}", extra))
            } else {
                Ok(Cli::RunAllOnce)
            }
        }
        "--list-jobs" => {
            if let Some(extra) = rest.into_iter().next() {
                Err(format!("unexpected argument for --list-jobs: {}", extra))
            } else {
                Ok(Cli::ListJobs)
            }
        }
        "--help" | "-h" | "help" => {
            if let Some(extra) = rest.into_iter().next() {
                Err(format!("unexpected argument for help: {}", extra))
            } else {
                Ok(Cli::Help)
            }
        }
        other => Err(format!("unknown command '{}'.\n{}", other, usage())),
    }
}

/// One line per ingest job: name plus cadence.
fn list_jobs_text() -> String {
    schedule::JOBS
        .iter()
        .map(|(name, secs)| format!("{}: every {}s", name, secs))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Spread for a job's first tick: even share of its period by table order
/// plus a name-hash jitter so equal-cadence jobs don't fire in lockstep.
fn stagger_delay(name: &str, period_secs: u64, index: usize) -> Duration {
    let period = period_secs.max(1);
    let spread = (index as u64 * period / schedule::JOBS.len().max(1) as u64) % period;
    let mut hash: u64 = 0;
    for b in name.bytes() {
        hash = hash.wrapping_mul(31).wrapping_add(u64::from(b));
    }
    let jitter = hash % period.min(600).max(1);
    Duration::from_secs((spread + jitter) % period)
}

/// Render an outcome line: the brief's `inserted=N` / `skipped=<note>` shape
/// plus the per-run wall time every job run must report.
fn format_outcome(outcome: &JobOutcome, elapsed_ms: u64) -> String {
    match &outcome.skipped {
        Some(note) => format!("skipped={} elapsed_ms={}", note, elapsed_ms),
        None => format!("inserted={} elapsed_ms={}", outcome.inserted, elapsed_ms),
    }
}

fn build_ctx(settings: &Settings) -> JobCtx<ChClient> {
    JobCtx {
        ch: ChClient::from_settings(settings),
        http: crate::jobs::http::http_client(),
        endpoints: Endpoints::from_env(),
    }
}

/// Run one job task forever: initial stagger, then sequential ticks that
/// never exit on job error.
async fn run_job_loop(
    name: &'static str,
    period_secs: u64,
    index: usize,
    ctx: JobCtx<ChClient>,
    mut shutdown: tokio::sync::watch::Receiver<bool>,
) {
    tokio::select! {
        _ = tokio::time::sleep(stagger_delay(name, period_secs, index)) => {}
        _ = shutdown.changed() => {
            tracing::info!(job = name, "ingest loop stopping during stagger");
            return;
        }
    }
    let mut tick = tokio::time::interval(Duration::from_secs(period_secs.max(1)));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            _ = tick.tick() => {
                let t = std::time::Instant::now();
                match schedule::run_job(name, &ctx, None).await {
                    Ok(outcome) => match &outcome.skipped {
                        Some(note) => tracing::info!(job = name, skipped = note, elapsed_ms = t.elapsed().as_millis() as u64, "ingest tick"),
                        None => tracing::info!(job = name, inserted = outcome.inserted, elapsed_ms = t.elapsed().as_millis() as u64, "ingest tick"),
                    },
                    Err(err) => tracing::warn!(job = name, error = %err, elapsed_ms = t.elapsed().as_millis() as u64, "ingest tick failed"),
                }
            }
            _ = shutdown.changed() => {
                tracing::info!(job = name, "ingest loop stopping");
                break;
            }
        }
    }
}

async fn run_once(job: &str, day: Option<NaiveDate>) {
    let settings = Settings::from_env();
    let ctx = build_ctx(&settings);
    let t = std::time::Instant::now();
    match schedule::run_job(job, &ctx, day).await {
        Ok(outcome) => {
            println!("job={}", job);
            println!(
                "{}",
                format_outcome(&outcome, t.elapsed().as_millis() as u64)
            );
        }
        Err(err) => {
            eprintln!("error: {} elapsed_ms={}", err, t.elapsed().as_millis());
            std::process::exit(1);
        }
    }
}

async fn run_all_once() {
    let settings = Settings::from_env();
    let ctx = build_ctx(&settings);
    let mut failed = 0;
    for (name, _) in schedule::JOBS {
        let t = std::time::Instant::now();
        match schedule::run_job(name, &ctx, None).await {
            Ok(outcome) => println!(
                "job={} {}",
                name,
                format_outcome(&outcome, t.elapsed().as_millis() as u64)
            ),
            Err(err) => {
                eprintln!(
                    "job={} error: {} elapsed_ms={}",
                    name,
                    err,
                    t.elapsed().as_millis()
                );
                failed += 1;
            }
        }
    }
    if failed > 0 {
        std::process::exit(1);
    }
}

async fn serve() {
    let settings = Settings::from_env();
    let pg = pg_pool(&settings.database_url);
    let ch = ChClient::from_settings(&settings);
    let interval = std::env::var("SCHEDULER_INTERVAL_SECS")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(300)
        .max(30);

    tracing::info!(interval_secs = interval, "scheduler started");
    let (shutdown_tx, _) = tokio::sync::watch::channel(false);
    let http = crate::jobs::http::http_client();
    let mut handles = Vec::new();
    for (index, (name, secs)) in schedule::JOBS.iter().enumerate() {
        let ctx = JobCtx {
            ch: ch.clone(),
            http: http.clone(),
            endpoints: Endpoints::from_env(),
        };
        handles.push(tokio::spawn(run_job_loop(
            name,
            *secs,
            index,
            ctx,
            shutdown_tx.subscribe(),
        )));
    }

    let mut tick = tokio::time::interval(Duration::from_secs(interval));
    loop {
        tokio::select! {
            _ = tick.tick() => {
                match alerts::evaluate_due(&pg, &ch).await {
                    Ok(summary) => tracing::info!(
                        evaluated = summary.evaluated,
                        fired = summary.fired,
                        skipped = summary.skipped,
                        "chart-alerts tick"
                    ),
                    Err(err) => tracing::warn!(error = %err, "chart-alerts tick failed"),
                }
            }
            _ = shutdown_signal() => {
                tracing::info!("scheduler stopping");
                break;
            }
        }
    }
    let _ = shutdown_tx.send(true);
    for handle in handles {
        let _ = handle.await;
    }
}

#[tokio::main]
async fn main() {
    dotenvy::dotenv().ok();
    tracing_subscriber::fmt().init();

    let argv: Vec<String> = std::env::args().collect();
    let cli = match parse_cli(&argv) {
        Ok(cli) => cli,
        Err(err) => {
            eprintln!("error: {}\n{}", err, usage());
            std::process::exit(2);
        }
    };
    match cli {
        Cli::Help => println!("{}", usage()),
        Cli::ListJobs => println!("{}", list_jobs_text()),
        Cli::RunOnce { job, day } => run_once(&job, day).await,
        Cli::RunAllOnce => run_all_once().await,
        Cli::Serve => serve().await,
    }
}

async fn shutdown_signal() {
    let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        .expect("failed to install SIGTERM handler");
    tokio::select! {
        _ = tokio::signal::ctrl_c() => {},
        _ = term.recv() => {},
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::NaiveDate;

    fn args(words: &[&str]) -> Vec<String> {
        words.iter().map(|w| w.to_string()).collect()
    }

    #[test]
    fn run_once_with_day_parses_job_and_date() {
        let cli = parse_cli(&args(&[
            "scheduler",
            "run-once",
            "funding",
            "--day",
            "2024-01-02",
        ]))
        .expect("valid run-once should parse");
        assert_eq!(
            cli,
            Cli::RunOnce {
                job: "funding".to_string(),
                day: Some(NaiveDate::from_ymd_opt(2024, 1, 2).unwrap()),
            }
        );
    }

    #[test]
    fn run_once_bad_day_errors_mentioning_date_format() {
        let err = parse_cli(&args(&[
            "scheduler",
            "run-once",
            "funding",
            "--day",
            "not-a-date",
        ]))
        .expect_err("bad --day should fail to parse");
        assert!(
            err.contains("YYYY-MM-DD"),
            "error should mention date format, got: {}",
            err
        );
    }

    #[test]
    fn run_once_unknown_job_accepted_at_parse() {
        let cli =
            parse_cli(&args(&["scheduler", "run-once", "bogus"])).expect("parse defers dispatch");
        assert_eq!(
            cli,
            Cli::RunOnce {
                job: "bogus".to_string(),
                day: None,
            }
        );
    }

    #[test]
    fn list_jobs_output_contains_all_ten_names() {
        let cli = parse_cli(&args(&["scheduler", "--list-jobs"])).expect("--list-jobs parses");
        assert_eq!(cli, Cli::ListJobs);
        let out = list_jobs_text();
        for (name, _) in schedule::JOBS {
            assert!(
                out.contains(name),
                "list-jobs output should contain {:?}, got:\n{}",
                name,
                out
            );
        }
    }

    #[test]
    fn bare_invocation_and_serve_mean_serve() {
        assert_eq!(parse_cli(&args(&["scheduler"])), Ok(Cli::Serve));
        assert_eq!(parse_cli(&args(&["scheduler", "serve"])), Ok(Cli::Serve));
    }

    #[test]
    fn run_all_once_and_help_parse() {
        assert_eq!(
            parse_cli(&args(&["scheduler", "run-all-once"])),
            Ok(Cli::RunAllOnce)
        );
        assert_eq!(parse_cli(&args(&["scheduler", "--help"])), Ok(Cli::Help));
    }

    #[test]
    fn run_once_without_job_is_an_error() {
        assert!(parse_cli(&args(&["scheduler", "run-once"])).is_err());
    }

    #[test]
    fn list_jobs_and_help_reject_trailing_args() {
        assert!(parse_cli(&args(&["scheduler", "--list-jobs", "extra"])).is_err());
        assert!(parse_cli(&args(&["scheduler", "--help", "extra"])).is_err());
    }

    #[test]
    fn outcome_line_carries_brief_tokens_and_elapsed() {
        let inserted = format_outcome(
            &JobOutcome {
                inserted: 5,
                skipped: None,
            },
            12,
        );
        assert!(
            inserted.contains("inserted=5"),
            "ok line must carry verbatim inserted=N, got: {}",
            inserted
        );
        assert!(
            inserted.contains("elapsed_ms=12"),
            "ok line must carry elapsed_ms, got: {}",
            inserted
        );
        let skipped = format_outcome(
            &JobOutcome {
                inserted: 0,
                skipped: Some("no-key".to_string()),
            },
            7,
        );
        assert!(
            skipped.contains("skipped=no-key"),
            "skip line must carry verbatim skipped=<note>, got: {}",
            skipped
        );
        assert!(
            skipped.contains("elapsed_ms=7"),
            "skip line must carry elapsed_ms, got: {}",
            skipped
        );
    }
}
