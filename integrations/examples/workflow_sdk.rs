//! Replay a retained workflow and sync all outcomes before forwarding them.

use std::{
    env,
    error::Error,
    fs::File,
    io::{self, Write},
    path::PathBuf,
    process::ExitCode,
};

use vellum_integrations::{Client, Workflow};

fn main() -> Result<ExitCode, Box<dyn Error>> {
    let mut args = env::args_os().skip(1);
    let input = args.next().ok_or("expected a retained workflow file")?;
    let receipts = PathBuf::from(args.next().ok_or("expected a fresh receipts file")?);
    if args.next().is_some() {
        return Err("expected only a workflow file and a receipts path".into());
    }
    let client = Client::new(&env::var("VELLUM_URL")?, &env::var("VELLUM_TOKEN")?)?;
    let workflow = Workflow::from_reader(File::open(input)?)?;
    let (admitted, mut retained) = workflow.submit_to_receipts(&client, &receipts)?;
    let mut output = io::stdout().lock();
    io::copy(&mut retained, &mut output)?;
    output.flush()?;
    Ok(if admitted {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(2)
    })
}
