fn main() -> anyhow::Result<()> {
    match mcp_bridge::run_with_args(std::env::args().skip(1))? {
        mcp_bridge::BridgeRunMode::Stdio => Ok(()),
        mcp_bridge::BridgeRunMode::Probe(result) => {
            use std::io::Write as _;

            let mut stdout = std::io::stdout().lock();
            stdout.write_all(result.output_bytes())?;
            stdout.flush()?;
            if result.ok {
                Ok(())
            } else {
                std::process::exit(78);
            }
        }
    }
}
