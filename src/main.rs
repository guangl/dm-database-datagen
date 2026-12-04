mod cli;
mod jdbc;
mod query;
mod snapshot;
mod synthesize;

#[tokio::main(flavor = "current_thread")]
async fn main() -> std::process::ExitCode {
    cli::execute().await
}
