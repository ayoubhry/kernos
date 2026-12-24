use std::process::ExitCode;

fn main() -> anyhow::Result<ExitCode> {
    vmm_cli::run()
}
