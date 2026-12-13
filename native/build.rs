//! Embeds the Zalo Blue `.ico` and Windows `VERSIONINFO` (`FileDescription = "Zalo Lite"`,
//! `ProductName = "Zalo Lite"`) into the `.exe` using `windres` so Windows Notifications,
//! Task Manager, and File Explorer display "Zalo Lite" with the Zalo icon instead of `zalo-lite-native.exe`.
use std::env;
use std::fs;
use std::path::PathBuf;
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-env-changed=ZALO_LITE_VERSION");
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }

    let raw_version = env::var("ZALO_LITE_VERSION")
        .ok()
        .filter(|v| !v.trim().is_empty())
        .or_else(|| env::var("CARGO_PKG_VERSION").ok())
        .unwrap_or_else(|| "0.3.1".to_string());
    let (maj, min, pat) = parse_win_semver(&raw_version);
    let ver_comma = format!("{maj},{min},{pat},0");
    let ver_dot = format!("{maj}.{min}.{pat}.0");

    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR missing"));
    let ico_path = out_dir.join("zalo.ico");
    let rc_path = out_dir.join("zalo.rc");
    let obj_path = out_dir.join("zalo_res.o");

    // 1. Write a valid 64x64 32-bit BGRA Windows .ico file
    let ico_bytes = build_zalo_ico(64);
    fs::write(&ico_path, ico_bytes).expect("Failed to write zalo.ico");

    // 2. Write Windows resource script (.rc) with Icon + FileDescription/ProductName = "Zalo Lite"
    let ico_escaped = ico_path.to_string_lossy().replace('\\', "\\\\");
    let rc_content = format!(
        r#"1 ICON "{ico_escaped}"
1 VERSIONINFO
FILEVERSION {ver_comma}
PRODUCTVERSION {ver_comma}
FILEOS 0x40004
FILETYPE 0x1
BEGIN
  BLOCK "StringFileInfo"
  BEGIN
    BLOCK "040904B0"
    BEGIN
      VALUE "CompanyName", "Zalo Lite"
      VALUE "FileDescription", "Zalo Lite"
      VALUE "FileVersion", "{ver_dot}"
      VALUE "InternalName", "Zalo Lite"
      VALUE "ProductName", "Zalo Lite"
      VALUE "ProductVersion", "{ver_dot}"
    END
  END
  BLOCK "VarFileInfo"
  BEGIN
    VALUE "Translation", 0x0409, 1200
  END
END
"#
    );
    fs::write(&rc_path, rc_content).expect("Failed to write zalo.rc");

    let res_path = out_dir.join("zalo_res.res");
    let target_env = env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
    let target_arch = env::var("CARGO_CFG_TARGET_ARCH").unwrap_or_default();

    // 3. Compile .rc -> resource object and link it into the executable.
    // On MSVC targets, prefer Windows SDK rc.exe (produces arch-neutral .res for x86/x64/arm64)
    // instead of host-arch MinGW windres (which defaults to x64 COFF and breaks x86/arm64 linking).
    if target_env == "msvc" {
        // Why: Windows defaults to a 1 MB stack reserve, which overflows (`0xC00000FD`) on 32-bit x86
        // during `wasmi` / `--self-check`; reserve 8 MB virtual stack (committed 4 KB on demand).
        println!("cargo:rustc-link-arg=/STACK:8388608");
        if let Some(rc_exe) = find_windows_sdk_rc() {
            if let Ok(s) = Command::new(rc_exe)
                .args(["/nologo", "/fo"])
                .arg(&res_path)
                .arg(&rc_path)
                .status()
            {
                if s.success() {
                    println!("cargo:rustc-link-arg={}", res_path.display());
                    return;
                }
            }
        }
    }

    let windres_format = match target_arch.as_str() {
        "x86" => Some("pe-i386"),
        "x86_64" => Some("pe-x86-64"),
        _ => None,
    };
    let Some(format) = windres_format else {
        return;
    };

    let status = Command::new("windres")
        .args([
            rc_path.to_str().unwrap(),
            "-F",
            format,
            "-O",
            "coff",
            "-o",
            obj_path.to_str().unwrap(),
        ])
        .status();

    if let Ok(s) = status {
        if s.success() {
            println!("cargo:rustc-link-arg={}", obj_path.display());
        }
    }

    // On windows-gnu toolchains, `webview2-com-sys` dynamically links `WebView2Loader.dll` instead
    // of the MSVC-only static library; copy the matching DLL into the target output dir so local
    // GNU builds launch directly without manual copying. CI MSVC builds remain a single .exe.
    if target_env == "gnu" {
        copy_gnu_webview2_loader(&out_dir, &target_arch);
    }
}

fn copy_gnu_webview2_loader(out_dir: &std::path::Path, target_arch: &str) {
    let arch_dir = match target_arch {
        "x86_64" => "x64",
        "x86" => "x86",
        "aarch64" => "arm64",
        _ => return,
    };
    let Some(profile_dir) = out_dir.ancestors().nth(3) else {
        return;
    };
    let build_dir = profile_dir.join("build");
    let Ok(entries) = fs::read_dir(&build_dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        if !name.to_string_lossy().starts_with("webview2-com-sys-") {
            continue;
        }
        let candidate = entry.path().join("out").join(arch_dir).join("WebView2Loader.dll");
        if candidate.is_file() {
            let dest = profile_dir.join("WebView2Loader.dll");
            let _ = fs::copy(&candidate, &dest);
            break;
        }
    }
}

fn find_windows_sdk_rc() -> Option<PathBuf> {
    if Command::new("rc.exe").arg("/?").output().is_ok() {
        return Some(PathBuf::from("rc.exe"));
    }
    let pf86 = env::var_os("ProgramFiles(x86)")
        .or_else(|| env::var_os("ProgramFiles"))
        .map(PathBuf::from)?;
    let bin_root = pf86.join("Windows Kits").join("10").join("bin");
    let mut versions: Vec<PathBuf> = fs::read_dir(bin_root)
        .ok()?
        .filter_map(|e| e.ok().map(|d| d.path()))
        .filter(|p| p.is_dir())
        .collect();
    versions.sort();
    let host_arch = match env::consts::ARCH {
        "aarch64" => "arm64",
        "x86" => "x86",
        _ => "x64",
    };
    for ver in versions.into_iter().rev() {
        let candidate = ver.join(host_arch).join("rc.exe");
        if candidate.is_file() {
            return Some(candidate);
        }
        let fallback = ver.join("x64").join("rc.exe");
        if fallback.is_file() {
            return Some(fallback);
        }
    }
    None
}

/// Builds an uncompressed 32-bit BGRA Windows `.ico` with a Zalo Blue rounded square + white bubble + "Z".
fn build_zalo_ico(size: u32) -> Vec<u8> {
    let s = size as f32;
    let radius = s * 0.22;

    // Pixel data in bottom-up BGRA order for ICO BMP DIB
    let mut xor_pixels = vec![0u8; (size * size * 4) as usize];
    for py in 0..size {
        let dst_y = size - 1 - py; // bottom-up
        for px in 0..size {
            let x = (px as f32 + 0.5) / s;
            let y = (py as f32 + 0.5) / s;

            let fx = (px as f32 + 0.5 - s * 0.5).abs() - (s * 0.5 - radius);
            let fy = (py as f32 + 0.5 - s * 0.5).abs() - (s * 0.5 - radius);
            let outside = (fx.max(0.0).hypot(fy.max(0.0)) + fx.max(fy).min(0.0)) - radius;
            let bg_alpha = (0.7 - outside).clamp(0.0, 1.0);
            if bg_alpha <= 0.01 {
                continue;
            }

            let bx = (x - 0.50) / 0.36;
            let by = (y - 0.47) / 0.31;
            let in_ellipse = bx * bx + by * by <= 1.0;
            let in_tail = x >= 0.19 && x <= 0.36 && y >= 0.68 && y <= 0.84 && (y - 0.68) <= (0.36 - x) * 1.15;
            let in_bubble = in_ellipse || in_tail;

            let in_z = if in_bubble {
                let top_bar = y >= 0.33 && y <= 0.415 && x >= 0.34 && x <= 0.66;
                let bot_bar = y >= 0.535 && y <= 0.62 && x >= 0.34 && x <= 0.66;
                let diag = if y >= 0.36 && y <= 0.59 && x >= 0.34 && x <= 0.66 {
                    let t = (y - 0.37) / 0.21;
                    (x - (0.62 - t * 0.24)).abs() <= 0.055
                } else {
                    false
                };
                top_bar || bot_bar || diag
            } else {
                false
            };

            let (r, g, b) = if in_bubble && !in_z {
                (255u8, 255u8, 255u8)
            } else {
                (0u8, 104u8, 255u8)
            };

            let idx = ((dst_y * size + px) * 4) as usize;
            xor_pixels[idx] = b;
            xor_pixels[idx + 1] = g;
            xor_pixels[idx + 2] = r;
            xor_pixels[idx + 3] = (bg_alpha * 255.0).round() as u8;
        }
    }

    // AND mask (1 bit per pixel, padded to 4-byte row stride)
    let mask_row_stride = ((size + 31) / 32) * 4;
    let and_mask = vec![0u8; (mask_row_stride * size) as usize];

    let image_size = 40 + xor_pixels.len() + and_mask.len();
    let mut out = Vec::with_capacity(22 + image_size);

    // ICONDIR (6 bytes)
    out.extend_from_slice(&0u16.to_le_bytes()); // reserved
    out.extend_from_slice(&1u16.to_le_bytes()); // type = 1 (ICO)
    out.extend_from_slice(&1u16.to_le_bytes()); // count = 1

    // ICONDIRENTRY (16 bytes)
    out.push(if size >= 256 { 0 } else { size as u8 });
    out.push(if size >= 256 { 0 } else { size as u8 });
    out.push(0); // palette
    out.push(0); // reserved
    out.extend_from_slice(&1u16.to_le_bytes()); // planes
    out.extend_from_slice(&32u16.to_le_bytes()); // bpp
    out.extend_from_slice(&(image_size as u32).to_le_bytes());
    out.extend_from_slice(&22u32.to_le_bytes()); // offset = 6 + 16

    // BITMAPINFOHEADER (40 bytes) — height is 2*size for XOR+AND masks
    out.extend_from_slice(&40u32.to_le_bytes());
    out.extend_from_slice(&(size as i32).to_le_bytes());
    out.extend_from_slice(&((size * 2) as i32).to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes()); // planes
    out.extend_from_slice(&32u16.to_le_bytes()); // bpp
    out.extend_from_slice(&0u32.to_le_bytes()); // BI_RGB
    out.extend_from_slice(&((xor_pixels.len() + and_mask.len()) as u32).to_le_bytes());
    out.extend_from_slice(&0i32.to_le_bytes());
    out.extend_from_slice(&0i32.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());

    out.extend_from_slice(&xor_pixels);
    out.extend_from_slice(&and_mask);
    out
}

/// Parses `X.Y.Z` into numeric `(major, minor, patch)` parts for Windows `VERSIONINFO`.
fn parse_win_semver(raw: &str) -> (u16, u16, u16) {
    let clean = raw.trim().trim_start_matches(['v', 'V']);
    let mut parts = clean.split('.').map(|s| s.parse::<u16>().unwrap_or(0));
    (
        parts.next().unwrap_or(0),
        parts.next().unwrap_or(0),
        parts.next().unwrap_or(0),
    )
}
