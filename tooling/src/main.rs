mod backfill_difficulty;
mod catalog_generate;
mod catalog_verify;
mod ch;
mod chart_docs;
mod e2e_onchain;
mod rotate_secrets;
mod seed_cohort;
mod seed_dev;
mod verify_backfill;

use clap::{Parser, Subcommand};

#[derive(Parser)]
#[command(name = "tooling", about = "CypherGlass dev/ops tooling (replaces scripts/*.py)")]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    CatalogGenerate {
        #[arg(long)]
        check: bool,
    },
    CatalogVerify {
        #[arg(long)]
        ledger: Option<std::path::PathBuf>,
        #[arg(long)]
        self_test: bool,
    },
    ChartDocs {
        #[arg(long)]
        check: bool,
    },
    RotateSecrets {
        #[arg(long)]
        check: bool,
        #[arg(long)]
        rotate_jwt: bool,
    },
    SeedDev {
        #[arg(long)]
        limit_days: Option<usize>,
    },
    E2eOnchain {
        #[arg(long)]
        apply_ddl: bool,
        #[arg(long)]
        seed: bool,
        #[arg(long)]
        check: bool,
    },
    BackfillDifficulty {
        #[arg(long)]
        execute: bool,
    },
    VerifyBackfill,
    SeedCohortFixture,
}

fn not_implemented() -> i32 {
    eprintln!("not implemented");
    2
}

#[tokio::main]
async fn main() {
    let code = match Cli::parse().cmd {
        Cmd::CatalogGenerate { check } => catalog_generate::run(&catalog_generate::repo_root(), check),
        Cmd::CatalogVerify { ledger, self_test } => {
            let root = catalog_generate::repo_root();
            let ledger_path = ledger.unwrap_or_else(|| root.join("docs/charts/parity-ledger.md"));
            catalog_verify::run(&root.join("docs/charts/chart-catalog.yaml"), &ledger_path, self_test)
        }
        Cmd::ChartDocs { check } => {
            chart_docs::run_in(&catalog_generate::repo_root(), check)
        }
        Cmd::RotateSecrets { rotate_jwt, .. } => {
            rotate_secrets::run(&catalog_generate::repo_root().join(".env"), rotate_jwt)
        }
        Cmd::SeedDev { limit_days } => {
            match seed_dev::run(&ch::ChClient::from_env(), limit_days.unwrap_or(0)).await {
                Ok(()) => 0,
                Err(e) => { eprintln!("{e}"); 1 }
            }
        }
        Cmd::E2eOnchain { apply_ddl, seed, check } => {
            let api = std::env::var("API_BASE").unwrap_or_else(|_| "http://localhost:8002".into());
            match e2e_onchain::run(&ch::ChClient::from_env(), &api, apply_ddl, seed, check).await {
                Ok(()) => 0,
                Err(e) => { eprintln!("{e}"); 1 }
            }
        }
        Cmd::BackfillDifficulty { execute } => {
            match backfill_difficulty::run(&ch::ChClient::from_env(), execute).await {
                Ok(()) => 0,
                Err(e) => { eprintln!("{e}"); 1 }
            }
        }
        Cmd::VerifyBackfill => {
            match verify_backfill::run(&ch::ChClient::from_env()).await {
                Ok(()) => 0,
                Err(e) => { eprintln!("{e}"); 1 }
            }
        }
        Cmd::SeedCohortFixture => {
            match seed_cohort::run(&ch::ChClient::from_env()).await {
                Ok(()) => 0,
                Err(e) => { eprintln!("{e}"); 1 }
            }
        }
    };
    std::process::exit(code);
}
