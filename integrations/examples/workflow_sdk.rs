//! Replay a retained workflow with a programmatic per-item callback.

use std::{
    env,
    error::Error,
    fs::File,
    io::{self, Write},
    process::ExitCode,
};

use vellum_integrations::{Client, Workflow};

fn main() -> Result<ExitCode, Box<dyn Error>> {
    let input = env::args_os()
        .nth(1)
        .ok_or("expected a retained workflow file")?;
    let client = Client::new(&env::var("VELLUM_URL")?, &env::var("VELLUM_TOKEN")?)?;
    let workflow = Workflow::from_reader(File::open(input)?)?;
    let mut output = io::stdout().lock();
    let admitted = workflow.submit(&client, |receipt| {
        serde_json::to_writer(&mut output, &receipt)?;
        output.write_all(b"\n")?;
        output.flush()
    })?;
    Ok(if admitted {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(2)
    })
}
