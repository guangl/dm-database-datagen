mod cli;
mod files;
mod model;
mod query;
mod repro;
mod snapshot;
mod synthesize;

fn main() -> std::process::ExitCode {
    cli::execute()
}
