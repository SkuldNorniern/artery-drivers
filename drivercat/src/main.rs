use std::env;
use std::fs;
use std::path::Path;
use std::process::ExitCode;

use drivercat::catalog::{CATALOG, load, render};
use drivercat::check::problems;
use drivercat::index::{Sources, publish};

const USAGE: &str = "usage: drivercat <repo> check
       drivercat <repo> catalog
       drivercat <repo> index <binaries> <archives> <index> <url-base> <abi>";

fn run(args: &[String]) -> Result<(), String> {
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    match args.as_slice() {
        [repo, "check"] => {
            let found = problems(Path::new(repo))?;
            if found.is_empty() {
                return Ok(());
            }
            Err(found.join("\n"))
        }
        [repo, "catalog"] => {
            let drivers = load(Path::new(repo))?;
            fs::write(Path::new(repo).join(CATALOG), render(&drivers))
                .map_err(|error| error.to_string())
        }
        [repo, "index", binaries, archives, index, url_base, abi] => {
            let drivers = load(Path::new(repo))?;
            let pin = publish(
                &drivers,
                &Sources {
                    binaries: Path::new(binaries),
                    archives: Path::new(archives),
                    index: Path::new(index),
                    url_base,
                    abi,
                },
            )?;
            println!("root.json blake3 {pin}");
            Ok(())
        }
        _ => Err(String::from(USAGE)),
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    match run(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("drivercat: {message}");
            ExitCode::FAILURE
        }
    }
}
