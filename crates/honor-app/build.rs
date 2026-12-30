//! Embeds the application icon and version resource without a frontend
//! framework: uses `windres` for the GNU toolchain or `rc.exe` for MSVC.

use std::env;
use std::fs;
use std::path::PathBuf;
use std::process::Command;

fn find_rc() -> Option<PathBuf> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    for root in [
        env::var_os("ProgramFiles(x86)").map(PathBuf::from),
        env::var_os("ProgramFiles").map(PathBuf::from),
    ]
    .into_iter()
    .flatten()
    {
        let kits = root.join("Windows Kits").join("10").join("bin");
        if let Ok(entries) = fs::read_dir(kits) {
            let mut versions: Vec<PathBuf> = entries.filter_map(|e| e.ok().map(|e| e.path())).collect();
            versions.sort();
            for version in versions.into_iter().rev() {
                for arch in ["x64", "x86"] {
                    let candidate = version.join(arch).join("rc.exe");
                    if candidate.is_file() {
                        candidates.push(candidate);
                    }
                }
            }
        }
    }
    candidates.into_iter().next()
}

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=icons/icon.ico");
    let version = env::var("CARGO_PKG_VERSION").unwrap_or_else(|_| "0.0.0".into());
    let numeric = version
        .split(|c: char| !c.is_ascii_digit())
        .filter(|part| !part.is_empty())
        .take(4)
        .map(|part| part.parse::<u16>().unwrap_or(0))
        .collect::<Vec<_>>();
    let mut parts = [0u16; 4];
    for (index, value) in numeric.iter().take(4).enumerate() {
        parts[index] = *value;
    }
    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR"));
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let icon = manifest_dir.join("icons").join("icon.ico");
    let icon_escaped = icon.to_string_lossy().replace('\\', "\\\\");
    let rc_path = out_dir.join("honor-control.rc");
    let rc = format!(
        "1 ICON \"{icon_escaped}\"\n\
1 VERSIONINFO\n\
FILEVERSION {v1},{v2},{v3},{v4}\n\
PRODUCTVERSION {v1},{v2},{v3},{v4}\n\
FILEOS 0x40004\n\
FILETYPE 0x1\n\
BEGIN\n\
 BLOCK \"StringFileInfo\"\n\
 BEGIN\n\
  BLOCK \"040904b0\"\n\
  BEGIN\n\
   VALUE \"ProductName\", \"Honor Control\\0\"\n\
   VALUE \"FileDescription\", \"Honor Control\\0\"\n\
   VALUE \"OriginalFilename\", \"HonorMagicBookHelper.exe\\0\"\n\
   VALUE \"FileVersion\", \"{version}\\0\"\n\
   VALUE \"ProductVersion\", \"{version}\\0\"\n\
  END\n\
 END\n\
 BLOCK \"VarFileInfo\"\n\
 BEGIN\n\
  VALUE \"Translation\", 0x409, 1200\n\
 END\n\
END\n",
        v1 = parts[0],
        v2 = parts[1],
        v3 = parts[2],
        v4 = parts[3],
        version = version,
    );
    if fs::write(&rc_path, rc).is_err() {
        return;
    }
    let target_env = env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
    if target_env == "msvc" {
        let res_path = out_dir.join("honor-control.res");
        let rc_program = find_rc().unwrap_or_else(|| PathBuf::from("rc"));
        let status = Command::new(rc_program)
            .arg("/nologo")
            .arg("/fo")
            .arg(&res_path)
            .arg(&rc_path)
            .status();
        if matches!(status, Ok(s) if s.success()) {
            println!("cargo:rustc-link-arg={}", res_path.display());
        }
    } else {
        let res_path = out_dir.join("honor-control.o");
        let status = Command::new("windres")
            .arg(&rc_path)
            .arg("-O")
            .arg("coff")
            .arg("-o")
            .arg(&res_path)
            .status();
        if matches!(status, Ok(s) if s.success()) {
            println!("cargo:rustc-link-arg={}", res_path.display());
        }
    }
}
