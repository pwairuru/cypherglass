mod catalog_generate;
mod ch;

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
        Cmd::CatalogVerify { .. } => not_implemented(),
        Cmd::ChartDocs { .. } => not_implemented(),
        Cmd::RotateSecrets { .. } => not_implemented(),
        Cmd::SeedDev { .. } => not_implemented(),
        Cmd::E2eOnchain { .. } => not_implemented(),
        Cmd::BackfillDifficulty { .. } => not_implemented(),
        Cmd::VerifyBackfill => not_implemented(),
        Cmd::SeedCohortFixture => not_implemented(),
    };
    std::process::exit(code);
}
