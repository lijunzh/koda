//! Builds the program that reads the Mac's own apps (`mac/main.swift`), as a
//! small app of its own: macOS asks for and remembers a permission by an app's
//! name and signature. `koda` carries its files and writes them out when it
//! first needs them (`src/mac_apps.rs`).
//!
//! The same sources and the same Xcode make the same bytes, so macOS keeps the
//! permission over updates of Koda that don't change the reader. Releases are
//! held to that ([`XCODE`], [`SIGNED_AS`]). Where it can't be built (no
//! Swift compiler, or not a Mac), Koda goes without: Settings then doesn't
//! offer the Mac's apps.

use std::env;
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

/// What the app is made of, in it.
const FILES: [&str; 5] = [
    "Contents/Info.plist",
    "Contents/MacOS/Koda",
    "Contents/Resources/Koda.icns",
    "Contents/Resources/Assets.car",
    "Contents/_CodeSignature/CodeResources",
];

/// The Xcode that a release builds it with (`KODA_RELEASE_MAC_READER`): with another,
/// the same sources make another program for macOS, and every user has to allow it anew.
const XCODE: &str = "/Applications/Xcode_26.6.app/Contents/Developer";

/// The signature (`CDHash`) that this gives, with the `codesign` of GitHub's machines. A
/// build for a release fails where it comes out differently, and names the new one. Put
/// that here only for a change that is worth asking every user again, and say so in the
/// changelog.
const SIGNED_AS: &str = "9d6b6d5e94336e35bac1eb6522d1a637c3e3101f";

fn main() {
    println!("cargo:rerun-if-changed=mac");
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-env-changed=KODA_REQUIRE_MAC_READER");
    println!("cargo:rerun-if-env-changed=KODA_RELEASE_MAC_READER");
    let out = PathBuf::from(env::var("OUT_DIR").unwrap());
    let app = out.join("Koda.app");
    let built = match env::var("CARGO_CFG_TARGET_OS").as_deref() {
        Ok("macos") => build(&app, &out)
            .inspect_err(|why| {
                // A release isn't made without it.
                assert!(env::var_os("KODA_REQUIRE_MAC_READER").is_none(), "{why}");
                println!(
                    "cargo:warning=Koda is built without its reader for the Mac's apps: {why}"
                );
            })
            .is_ok(),
        _ => false,
    };
    let mut code = String::from("&[\n");
    for file in FILES.iter().filter(|_| built) {
        let path = app.join(file);
        writeln!(code, "    ({file:?}, include_bytes!({path:?}) as &[u8]),").unwrap();
    }
    code.push(']');
    fs::write(out.join("reader.rs"), code).unwrap();
}

fn build(app: &Path, out: &Path) -> Result<(), String> {
    let arch = match env::var("CARGO_CFG_TARGET_ARCH").as_deref() {
        Ok("aarch64") => "arm64",
        Ok("x86_64") => "x86_64",
        other => return Err(format!("it isn't made for {other:?}")),
    };
    let source = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap()).join("mac");
    let _ = fs::remove_dir_all(app);
    let failed = |e: std::io::Error| e.to_string();
    for folder in ["Contents/MacOS", "Contents/Resources"] {
        fs::create_dir_all(app.join(folder)).map_err(failed)?;
    }
    // `Assets.car` is the app's icon (a link to it): macOS 26 and later draw the other
    // kind small, on a gray plate.
    for (file, at) in [
        ("Info.plist", FILES[0]),
        ("Koda.icns", FILES[2]),
        ("Assets.car", FILES[3]),
    ] {
        fs::copy(source.join(file), app.join(at)).map_err(failed)?;
    }
    run(Command::new("xcrun")
        .args([
            "swiftc",
            "-O",
            "-target",
            &format!("{arch}-apple-macosx13.0"),
        ])
        .arg("-module-cache-path")
        .arg(out.join("swift-modules"))
        .arg("-o")
        .arg(app.join(FILES[1]))
        // By its name alone, so that no path gets into the program.
        .current_dir(&source)
        .args([
            "main.swift",
            "Calendar.swift",
            "Database.swift",
            "Mail.swift",
            "Messages.swift",
        ]))?;
    // Ad hoc, as the desktop app is: no Apple Developer ID. With the hardened
    // runtime, or anyone who starts it could load code of theirs into it
    // (`DYLD_INSERT_LIBRARIES`) and use its permissions; that runtime wants the
    // calendar named in the entitlements.
    run(Command::new("codesign")
        .args(["--force", "--sign", "-", "--options", "runtime"])
        .arg("--entitlements")
        .arg(source.join("Koda.entitlements"))
        .arg(app))?;
    match for_release() {
        true => signed_as_before(app),
        false => Ok(()),
    }
}

fn for_release() -> bool {
    env::var_os("KODA_RELEASE_MAC_READER").is_some()
}

fn signed_as_before(app: &Path) -> Result<(), String> {
    let shown = Command::new("codesign").args(["-dvvv"]).arg(app).output();
    let shown = shown.map_err(|e| format!("codesign: {e}"))?;
    let shown = String::from_utf8_lossy(&shown.stderr);
    match shown.lines().find_map(|line| line.strip_prefix("CDHash=")) {
        Some(SIGNED_AS) => Ok(()),
        other => Err(format!(
            "the reader's signature is {}, not {SIGNED_AS} as before: users would have to allow it \
             again (see SIGNED_AS in koda-server/build.rs)",
            other.unwrap_or("missing")
        )),
    }
}

fn run(command: &mut Command) -> Result<(), String> {
    let program = command.get_program().to_string_lossy().into_owned();
    // Cargo's own settings for the linker aren't meant for these.
    command.env_remove("SDKROOT");
    command.env_remove("MACOSX_DEPLOYMENT_TARGET");
    if for_release() {
        command.env("DEVELOPER_DIR", XCODE);
    }
    let output = command.output().map_err(|e| format!("{program}: {e}"))?;
    if output.status.success() {
        return Ok(());
    }
    let said = String::from_utf8_lossy(&output.stderr);
    let last: Vec<&str> = said.lines().filter(|line| !line.is_empty()).collect();
    let from = last.len().saturating_sub(5);
    Err(format!("{program}: {}", last[from..].join(" | ")))
}
