use anyhow::Result;

fn main() -> Result<()> {
    let code = cdx_wrapper::session::run()?;
    std::process::exit(code);
}
