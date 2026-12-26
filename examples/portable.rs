//! Pack only the documented release files, never a whole build directory.
//! Run after the x64 release build via cargo run --locked --example portable.
use sha2::{Digest, Sha256};
use std::{
    env,
    error::Error,
    fs,
    io::{Cursor, Write},
    path::{Path, PathBuf},
    process::Command,
};
use zip::{write::SimpleFileOptions, ZipWriter};

#[path = "../src/package_files.rs"]
mod package_files;
const VERSION: &str = env!("CARGO_PKG_VERSION");
const TARGET: &str = "x86_64-pc-windows-msvc";
type Result<T> = std::result::Result<T, Box<dyn Error>>;

fn notices() -> Result<Vec<u8>> {
    let output = Command::new(env::var_os("CARGO").unwrap_or_else(|| "cargo".into()))
        .args([
            "metadata",
            "--locked",
            "--offline",
            "--format-version",
            "1",
            "--filter-platform",
            TARGET,
        ])
        .output()?;
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).into_owned().into());
    }
    let data: serde_json::Value = serde_json::from_slice(&output.stdout)?;
    let mut text=String::from("MacDock for Windows\n\nOriginal project by Jayson Christopher Lim, MIT (see LICENSE).\nBased on Yuniuy/MacDock v49.7.1. Fork maintained at https://github.com/st-cx/MacDock\nFonts: Inter, Plate Display and Plate Text (derived from Inter), Source Han Sans CN.\nThe font licenses are in the fonts directory.\n\nRust dependencies for the x64 target, including build tools. Where a choice exists,\nthe corresponding MIT or MIT-0 text is reproduced below.\n");
    for pkg in data["packages"].as_array().ok_or("missing Cargo packages")? {
        let name = pkg["name"].as_str().ok_or("missing name")?;
        if name == env!("CARGO_PKG_NAME") {
            continue;
        }
        let dir = Path::new(pkg["manifest_path"].as_str().ok_or("no manifest")?)
            .parent()
            .ok_or("no crate dir")?;
        let license = pkg["license"].as_str().ok_or("missing license")?;
        text.push_str(&format!(
            "\n====================================================\n{} {}  ({})\n{}\n\n",
            name,
            pkg["version"].as_str().ok_or("no version")?,
            license,
            pkg["repository"].as_str().unwrap_or("")
        ));
        let path = ["LICENSE-MIT", "LICENSE-MIT0", "LICENSE"]
            .iter()
            .map(|s| dir.join(s))
            .find(|p| p.is_file())
            .ok_or_else(|| format!("review license of {name}"))?;
        text.push_str(fs::read_to_string(path)?.trim());
        text.push('\n');
        if license.contains("Unicode-3.0") {
            text.push_str(&fs::read_to_string(dir.join("LICENSE-UNICODE"))?);
            text.push('\n');
        }
    }
    Ok(text.into_bytes())
}

#[path = "../src/switcher/pair.rs"]
mod pair;

fn source(name: &str) -> Result<Vec<u8>> {
    let path = match name {
        "Third-party notices.txt" => return notices(),
        "macdock.exe" => PathBuf::from("target").join(TARGET).join("release").join(name),
        "Quick Start - English.txt" => PathBuf::from("docs/quick-start.en.txt"),
        "先读我 - 使用说明.txt" => PathBuf::from("docs/quick-start.zh-CN.txt"),
        "Release Notes.md" => PathBuf::from(format!("docs/release-v{VERSION}.md")),
        _ => PathBuf::from(name),
    };
    let mut b = fs::read(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    if b.is_empty() {
        return Err(format!("empty file {name}").into());
    }
    if name == "macdock.exe" && (!b.starts_with(b"MZ") || !b.windows(VERSION.len()).any(|w| w == VERSION.as_bytes())) {
        return Err("rebuild macdock.exe for this version first".into());
    }
    if name == "macdock.exe" {
        let helper = fs::read(path.with_file_name("macdock-hotkeys.exe"))?;
        if !pair::contains_component(&b, &helper) {
            return Err("missing or mismatched shortcut component; run scripts/build-portable.ps1".into());
        }
    }
    if name.ends_with(".txt") && !name.starts_with("fonts/") {
        let s = std::str::from_utf8(&b)?
            .trim_start_matches('\u{feff}')
            .replace("\r\n", "\n");
        b = format!("\u{feff}{}", s.replace('\n', "\r\n")).into_bytes();
    }
    Ok(b)
}

fn main() -> Result<()> {
    env::set_current_dir(env!("CARGO_MANIFEST_DIR"))?;
    let dest = Path::new("dist");
    let name = format!("MacDock-V{VERSION}-Windows-x64.zip");
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    let opts = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    for &n in package_files::FILES {
        let data = source(n)?;
        zip.start_file(n, opts)?;
        zip.write_all(&data)?;
    }
    let bytes = zip.finish()?.into_inner();
    let checksum = format!("{:x}  {name}\n", Sha256::digest(&bytes));
    fs::create_dir_all(dest)?;
    fs::write(dest.join(&name), bytes)?;
    fs::write(dest.join(format!("{name}.sha256")), &checksum)?;
    print!("{checksum}");
    Ok(())
}
