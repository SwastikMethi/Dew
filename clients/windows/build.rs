use std::{env, fs, path::Path};

fn stage(source: &Path, dest: &Path) {
    fs::create_dir_all(dest).unwrap();
    for entry in fs::read_dir(source).unwrap() {
        let entry = entry.unwrap();
        let target = dest.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            stage(&entry.path(), &target);
        } else {
            fs::copy(entry.path(), target).unwrap();
        }
    }
}

fn main() {
    for key in ["DEW_PUBLIC_PROJECT", "DEW_PUBLIC_KEY"] {
        println!("cargo:rerun-if-env-changed={key}");
    }
    let url = env::var("DEW_PUBLIC_PROJECT").unwrap_or_default();
    let key = env::var("DEW_PUBLIC_KEY").unwrap_or_default();
    if !url.is_empty() || !key.is_empty() {
        let id = url
            .strip_prefix("https://")
            .and_then(|s| s.strip_suffix(".supabase.co"));
        assert!(
            id.is_some_and(|s| (1..=63).contains(&s.len())
                && s.bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')),
            "Invalid public Supabase project URL"
        );
        assert!(
            key.strip_prefix("sb_publishable_").is_some_and(
                |s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
            ),
            "Only a Supabase publishable key can be bundled"
        );
        println!("cargo:rustc-env=DEW_BUNDLED_URL={url}");
        println!("cargo:rustc-env=DEW_BUNDLED_KEY={key}");
    }
    println!("cargo:rerun-if-changed=companion");
    println!("cargo:rerun-if-changed=terra");
    if env::var_os("CARGO_CFG_WINDOWS").is_some() {
        let out = env::var_os("OUT_DIR").unwrap();
        if env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
            let rc = env::var_os("ProgramFiles(x86)")
                .map(|root| Path::new(&root).join("Windows Kits/10/bin"))
                .and_then(|bin| {
                    fs::read_dir(bin).ok()?.filter_map(Result::ok)
                        .map(|entry| entry.path().join("x64/rc.exe"))
                        .filter(|path| path.is_file()).max()
                })
                .unwrap_or_else(|| "rc.exe".into());
            let resource = Path::new(&out).join("dew.res");
            assert!(std::process::Command::new(rc).arg("/nologo")
                .arg("/fo").arg(&resource).arg("terra/dew.rc")
                .status().expect("Windows SDK resource compiler").success());
            for bin in ["dew", "freefall-windows"] {
                println!("cargo:rustc-link-arg-bin={bin}={}", resource.display());
            }
        }
        let dest = Path::new(&out).ancestors().nth(3).unwrap().join("companion");
        stage(Path::new("companion"), &dest);
        for file in ["Terra.html", "bar.js"] {
            fs::copy(Path::new("terra").join(file), dest.join(file)).unwrap();
        }
    }
}
