//! Embeds assets/clipfarm.ico and standard Windows VERSIONINFO metadata into ClipFarm.exe
//! on Windows targets (GNU & MSVC). Never fails the build if the resource compiler is missing.
use std::env;
use std::path::{Path, PathBuf};
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=assets/clipfarm.ico");
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=Cargo.toml");

    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }

    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
    let ico_path = manifest_dir.join("assets").join("clipfarm.ico");
    let pkg_ver = env::var("CARGO_PKG_VERSION").unwrap_or_else(|_| "0.6.0".to_string());
    let parts: Vec<u16> = pkg_ver
        .split('.')
        .take(3)
        .map(|s| s.parse::<u16>().unwrap_or(0))
        .collect();
    let v_maj = parts.first().copied().unwrap_or(0);
    let v_min = parts.get(1).copied().unwrap_or(6);
    let v_pat = parts.get(2).copied().unwrap_or(0);

    let out_dir = PathBuf::from(env::var("OUT_DIR").unwrap());
    let rc_path = out_dir.join("clipfarm_res.rc");

    let mut rc_contents = String::new();
    if ico_path.is_file() {
        // Use forward slashes in .rc so both windres and rc.exe parse the path cleanly
        let ico_rc = ico_path.to_string_lossy().replace('\\', "/");
        rc_contents.push_str(&format!("1 ICON \"{ico_rc}\"\n\n"));
    } else {
        println!("cargo:warning=assets/clipfarm.ico not found; skipping Windows icon embedding");
    }

    // Standard Windows VERSIONINFO resource for File Explorer Properties & release provenance
    rc_contents.push_str(&format!(
        r#"1 VERSIONINFO
FILEVERSION {v_maj},{v_min},{v_pat},0
PRODUCTVERSION {v_maj},{v_min},{v_pat},0
FILEOS 0x40004
FILETYPE 0x1
BEGIN
  BLOCK "StringFileInfo"
  BEGIN
    BLOCK "040904B0"
    BEGIN
      VALUE "CompanyName", "ClipFarm"
      VALUE "FileDescription", "ClipFarm Studio — Video Stitcher, Shorts Remix & YouTube Uploader"
      VALUE "FileVersion", "{pkg_ver}.0"
      VALUE "InternalName", "ClipFarm"
      VALUE "LegalCopyright", "MIT License"
      VALUE "OriginalFilename", "ClipFarm.exe"
      VALUE "ProductName", "ClipFarm Studio"
      VALUE "ProductVersion", "{pkg_ver}"
    END
  END
  BLOCK "VarFileInfo"
  BEGIN
    VALUE "Translation", 0x0409, 1200
  END
END
"#
    ));

    if std::fs::write(&rc_path, rc_contents).is_err() {
        println!("cargo:warning=could not write clipfarm_res.rc; skipping Windows resource embedding");
        return;
    }

    let target_env = env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
    if target_env == "msvc" {
        let res_path = out_dir.join("clipfarm_res.res");
        if compile_msvc_resource(&rc_path, &res_path) {
            println!("cargo:rustc-link-arg={}", res_path.display());
        } else {
            println!("cargo:warning=rc.exe/llvm-rc not found or failed; skipping Windows resource embedding");
        }
    } else {
        let obj_path = out_dir.join("clipfarm_res.o");
        let windres_candidates = ["x86_64-w64-mingw32-windres", "windres"];
        let mut ok = false;
        for tool in windres_candidates {
            if let Ok(s) = Command::new(tool)
                .args(["-O", "coff", "-i"])
                .arg(&rc_path)
                .args(["-o"])
                .arg(&obj_path)
                .status()
            {
                if s.success() {
                    println!("cargo:rustc-link-arg={}", obj_path.display());
                    ok = true;
                    break;
                }
            }
        }
        if !ok {
            println!("cargo:warning=windres not found or failed; skipping Windows resource embedding");
        }
    }
}

fn compile_msvc_resource(rc_path: &Path, res_path: &Path) -> bool {
    for tool in msvc_rc_candidates() {
        let attempts: [&[&str]; 2] = [&["/nologo", "/fo"], &["/FO"]];
        for flags in attempts {
            let status = Command::new(&tool)
                .args(flags)
                .arg(res_path)
                .arg(rc_path)
                .status();
            if matches!(status, Ok(s) if s.success()) && res_path.is_file() {
                return true;
            }
        }
    }
    false
}

/// rc.exe is often not on PATH on GitHub's windows-latest image.
/// Search PATH first, then the Windows SDK kit folders.
fn msvc_rc_candidates() -> Vec<PathBuf> {
    let mut out = Vec::new();
    out.push(PathBuf::from("rc.exe"));
    out.push(PathBuf::from("llvm-rc"));

    if let Ok(sdk) = env::var("WindowsSdkDir") {
        let bin = PathBuf::from(sdk).join("bin");
        collect_rc_under(&bin, &mut out);
    }
    if let Ok(ver) = env::var("WindowsSDKVersion") {
        for root in sdk_roots() {
            let p = root.join(ver.trim_end_matches('\\')).join("x64").join("rc.exe");
            if p.is_file() {
                out.push(p);
            }
        }
    }
    for root in sdk_roots() {
        collect_rc_under(&root, &mut out);
    }
    out
}

fn sdk_roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    for key in ["ProgramFiles(x86)", "ProgramFiles"] {
        if let Ok(pf) = env::var(key) {
            roots.push(PathBuf::from(pf.clone()).join("Windows Kits").join("10").join("bin"));
            roots.push(PathBuf::from(pf).join("Windows Kits").join("8.1").join("bin"));
        }
    }
    roots
}

fn collect_rc_under(dir: &Path, out: &mut Vec<PathBuf>) {
    let direct = dir.join("x64").join("rc.exe");
    if direct.is_file() {
        out.push(direct);
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut versions: Vec<PathBuf> = entries.flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect();
    versions.sort();
    versions.reverse();
    for v in versions {
        let rc = v.join("x64").join("rc.exe");
        if rc.is_file() && !out.iter().any(|p| p == &rc) {
            out.push(rc);
        }
        let rc86 = v.join("x86").join("rc.exe");
        if rc86.is_file() && !out.iter().any(|p| p == &rc86) {
            out.push(rc86);
        }
    }
}
