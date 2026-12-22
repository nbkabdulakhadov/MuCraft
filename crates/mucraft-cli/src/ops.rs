//! The operations of `mucraft::ops` as commands: `mucraft select in.pdf
//! out.pdf 3,1`, `mucraft pipe -s '[{"op": "merge"}, …]' -o out.pdf a.pdf b.pdf`.

use mucraft::formats::zip::ZipWriter;
use mucraft::ops::{self, Effect, File, Kind, Op, Run, Stage};
use mucraft::util::json::Json;
use std::path::Path;
use std::process::exit;

fn die(e: impl std::fmt::Display) -> ! {
    eprintln!("error: {e}");
    exit(1)
}

fn read(path: &str) -> File {
    match mucraft::util::file::read(Path::new(path)) {
        Ok(d) => File::new(path, d),
        Err(e) => die(format!("cannot open {path}: {e}")),
    }
}

/// Lists the operations, for the help of the program.
pub fn list() -> String {
    let mut out = String::new();
    for op in ops::OPS.iter().flat_map(|o| o.iter()) {
        out += &format!("  mucraft {:<20} {}\n", op.name, op.help);
    }
    out + "  mucraft pipe                 several of them in turn: -s '[{\"op\": \"select\", \"pages\": \"1-2\"}, …]' (or -s @FILE)\n"
}

fn help(op: &Op) -> ! {
    let files = match op.run {
        Run::All(_) => "-o OUT IN...",
        Run::Each(_) => "IN OUT",
    };
    let pages = if matches!(op.run, Run::Each(_)) && op.option("pages").is_some() { " [PAGES]" } else { "" };
    eprintln!("mucraft {}: {}\n\nusage: mucraft {} [OPTIONS] {files}{pages}\n", op.name, op.help, op.name);
    for o in op.opts {
        let kind = match o.kind {
            Kind::Text => "TEXT",
            Kind::Number | Kind::Integer => "NUMBER",
            Kind::Length => "LENGTH",
            Kind::Flag => "",
            Kind::Pages => "PAGES",
            Kind::File => "FILE",
            Kind::List | Kind::Object => "JSON",
        };
        eprintln!("  {:<34} {}{}", format!("--{} {kind}", dashed(o.name)), o.help, if o.required { " (needed)" } else { "" });
    }
    eprintln!("  {:<34} the password of encrypted files", "-p PASSWORD");
    eprintln!("  {:<34} a file, a folder, a .zip or a name with %d; with it all other names are of files to read", "-o OUT");
    eprintln!("\nPAGES: 3, 2-5, 3-, -3, odd, even, last, all; ! before a part takes its pages out.");
    exit(2)
}

/// `dropSignatures` as `drop-signatures`.
fn dashed(s: &str) -> String {
    s.chars().flat_map(|c| if c.is_ascii_uppercase() { vec!['-', c.to_ascii_lowercase()] } else { vec![c] }).collect()
}

/// Options that have a letter, too.
fn short(op: &str, flag: &str) -> Option<(&'static str, Option<&'static str>)> {
    Some(match (op, flag) {
        ("split", "-r") => ("ranges", None),
        ("split", "-n") => ("every", None),
        ("split", "-e") => ("every", Some("1")),
        _ => return None,
    })
}

/// Runs an operation as a command; false if there is none with this name.
pub fn command(name: &str, argv: &[String]) -> bool {
    let op = match ops::find(name) {
        Some(o) => Some(o),
        None if name == "pipe" => None,
        None => return false,
    };
    let mut stage = Stage::new(name);
    let mut stages: Option<Vec<Stage>> = None;
    let (mut out, mut word, mut names, mut files) = (None, None, Vec::new(), Vec::new());
    let mut it = argv.iter();
    while let Some(a) = it.next() {
        let mut value = |what: &str| it.next().cloned().unwrap_or_else(|| die(format!("{name}: {what} needs a value")));
        match a.as_str() {
            "-h" | "--help" => op.map_or_else(|| die("usage: mucraft pipe -s STAGES -o OUT IN..."), |o| help(o)),
            "-o" => out = Some(value("-o")),
            "-p" => word = Some(value("-p")),
            "-s" if op.is_none() => {
                let v = value("-s");
                let v = match v.strip_prefix('@') {
                    Some(f) => std::fs::read_to_string(f).unwrap_or_else(|e| die(format!("{f}: {e}"))),
                    None => v,
                };
                stages = Some(Json::parse(&v).and_then(|j| Stage::list(&j)).unwrap_or_else(|e| die(e)));
            }
            f if f.len() > 1 && f.starts_with('-') && op.is_some() => {
                let Some(op) = op else { continue };
                let (given, inline) = f.split_once('=').map_or((f, None), |(a, b)| (a, Some(b.to_string())));
                let known = short(name, given);
                let long = given.trim_start_matches('-');
                // `--no-dedup` for `--dedup=false`.
                let (long, inline) = match long.strip_prefix("no-") {
                    Some(l) if op.opts.iter().any(|o| o.kind == Kind::Flag && dashed(o.name) == l) => (l, Some("false".to_string())),
                    _ => (long, inline),
                };
                let Some(o) = op.opts.iter().find(|o| known.map_or(o.name == long || dashed(o.name) == long, |k| k.0 == o.name)) else { die(format!("{name} has no option {given} (see mucraft {name} --help)")) };
                let v = match known.and_then(|k| k.1).map(|v| v.to_string()).or(inline) {
                    Some(v) => v,
                    None if o.kind == Kind::Flag => String::new(),
                    None => value(given),
                };
                if o.kind == Kind::File {
                    files.push(read(&v));
                }
                // A list may be given without the signs of JSON.
                let v = if o.kind == Kind::List && !v.trim_start().starts_with('[') {
                    let part = |s: &str| s.trim().parse::<f64>().map_or_else(|_| Json::from(s.trim()), |n| if known.is_some() { Json::from(s.trim()) } else { Json::Num(n) });
                    Json::Arr(v.split(',').map(part).collect()).to_string()
                } else {
                    v
                };
                stage.options.set(o.name, op.read(o.name, &v).unwrap_or_else(|e| die(e)));
            }
            f => names.push(f.to_string()),
        }
    }
    let all = op.is_none_or(|o| matches!(o.run, Run::All(_)));
    if !all && out.is_none() && names.len() > 1 {
        // IN OUT [PAGES]
        if names.len() == 3 && op.is_some_and(|o| o.option("pages").is_some()) {
            stage.options.set("pages", Json::from(names.remove(2)));
        }
        out = Some(names.remove(1));
        if names.len() > 1 {
            die(format!("{name}: too many names; see mucraft {name} --help"));
        }
    }
    let (Some(out), false) = (out, names.is_empty()) else {
        match op {
            Some(o) => help(o),
            None => die("usage: mucraft pipe -s STAGES -o OUT IN..."),
        }
    };
    let mut list = match (op, stages) {
        (Some(_), _) => vec![stage],
        (None, Some(s)) => s,
        _ => die("pipe: -s with the stages is needed"),
    };
    files.extend(names.iter().map(|n| read(n)));
    // Stages of a pipe name files as they are given, or without folders.
    for s in &mut list {
        for o in ops::find(&s.op).map_or(&[][..], |o| o.opts).iter().filter(|o| o.kind == Kind::File) {
            let Some(want) = s.options.get(o.name).and_then(|v| v.as_str()).map(|v| v.to_string()) else { continue };
            if files.iter().any(|f| f.name == want) {
                continue;
            }
            match files.iter().find(|f| f.name.rsplit('/').next() == Some(&want)).map(|f| f.name.clone()) {
                Some(n) => s.options.set(o.name, Json::from(n)),
                None => files.push(read(&want)),
            }
        }
    }
    // Files that are written anew are decrypted first; the others stay
    // encrypted.
    let locked = files.iter().any(|f| f.data.windows(8).any(|w| w == b"/Encrypt"));
    let rewrites = list.iter().any(|s| ops::find(&s.op).is_some_and(|o| o.effect == Effect::Rewrites));
    let word = word.unwrap_or_default();
    if locked && rewrites && list[0].op != "decrypt" {
        let mut d = Stage::new("decrypt");
        d.options.set("password", Json::from(word.as_str()));
        if let Some(v) = list.iter().find_map(|s| s.options.get("dropSignatures").cloned()) {
            d.options.set("dropSignatures", v);
        }
        list.insert(0, d);
    } else if !word.is_empty() && list[0].op == "decrypt" && list[0].options.get("password").is_none() {
        list[0].options.set("password", Json::from(word.as_str()));
    }
    match ops::run_with(&list, &files, &word) {
        Ok(made) => write(&out, &made),
        Err(e) => die(e),
    }
    true
}

/// Writes one file under the name given; several into a folder, a ZIP file,
/// or under names with their number.
fn write(out: &str, files: &[File]) {
    let own = |f: &File| f.name.rsplit('/').next().unwrap_or("out.pdf").to_string();
    let put = |path: &Path, d: &[u8]| {
        if let Err(e) = std::fs::write(path, d) {
            die(format!("writing {}: {e}", path.display()));
        }
    };
    let folder = out.ends_with('/') || Path::new(out).is_dir();
    match files {
        [f] if out == "-" => {
            use std::io::Write;
            let _ = std::io::stdout().write_all(&f.data);
        }
        [f] if !folder && !out.to_ascii_lowercase().ends_with(".zip") => put(Path::new(&out.replace("%d", "1")), &f.data),
        _ if out.to_ascii_lowercase().ends_with(".zip") => {
            let mut z = ZipWriter::new();
            files.iter().for_each(|f| z.add(&own(f), &f.data, !f.name.ends_with(".pdf")));
            put(Path::new(out), &z.finish());
        }
        _ if out.contains("%d") => files.iter().enumerate().for_each(|(i, f)| put(Path::new(&out.replace("%d", &(i + 1).to_string())), &f.data)),
        _ => {
            if let Err(e) = std::fs::create_dir_all(out) {
                die(format!("{out}: {e}"));
            }
            files.iter().for_each(|f| put(&Path::new(out).join(own(f)), &f.data));
        }
    }
}
