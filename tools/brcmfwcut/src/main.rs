use brcmfwcut::{PARTS, cut};
use std::env;
use std::fs;
use std::path::Path;
use std::process::ExitCode;

fn run(object: &Path, out: &Path) -> Result<(), String> {
    let bytes = fs::read(object).map_err(|error| format!("read object: {error}"))?;
    let cuts = cut(&bytes, &PARTS).map_err(|error| error.to_string())?;
    fs::create_dir_all(out).map_err(|error| format!("create output: {error}"))?;
    for part in &cuts {
        fs::write(out.join(part.package), &part.bytes)
            .map_err(|error| format!("write {}: {error}", part.package))?;
        println!("{} {} bytes", part.package, part.bytes.len());
    }
    Ok(())
}

fn main() -> ExitCode {
    let mut args = env::args().skip(1);
    let (Some(object), Some(out)) = (args.next(), args.next()) else {
        eprintln!("usage: brcmfwcut <broadcom-wl object (.o or .ko)> <output dir>");
        return ExitCode::from(2);
    };
    match run(Path::new(&object), Path::new(&out)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("brcmfwcut: {message}");
            ExitCode::FAILURE
        }
    }
}
