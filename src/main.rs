mod cli;
mod files;
mod model;
mod query;
mod repro;
mod snapshot;
mod synthesize;

#[tokio::main(flavor = "current_thread")]
async fn main() -> std::process::ExitCode {
    cli::execute().await
}
