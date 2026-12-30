// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

// cSpell: ignore exitcode Iprelude lldb lslint NDEBUG Ycprelude Yuprelude
use i_slint_compiler::{diagnostics::BuildDiagnostics, *};
use std::error::Error;
use std::io::Write;
use std::ops::Deref;

pub fn test(testcase: &test_driver_lib::TestCase) -> Result<(), Box<dyn Error>> {
    let source = std::fs::read_to_string(&testcase.absolute_path)?;

    let include_paths = test_driver_lib::extract_include_paths(&source)
        .map(std::path::PathBuf::from)
        .collect::<Vec<_>>();
    let library_paths = test_driver_lib::extract_library_paths(&source)
        .map(|(k, v)| (k.to_string(), std::path::PathBuf::from(v)))
        .collect::<std::collections::HashMap<_, _>>();

    let cpp_namespace = test_driver_lib::extract_cpp_namespace(&source);

    let output_format = generator::OutputFormat::Cpp(generator::cpp::Config {
        namespace: cpp_namespace,
        ..Default::default()
    });

    let mut compiler_config = CompilerConfiguration::new(output_format.clone());
    compiler_config.include_paths = include_paths;
    compiler_config.library_paths = library_paths;
    compiler_config.style = testcase.requested_style.map(str::to_string);
    compiler_config.debug_info = true;
    compiler_config.edition = Some(test_driver_lib::edition_or_current(&source).parse()?);
    if source.contains("//bundle-translations") {
        compiler_config.bundled_translations_path =
            Some(testcase.absolute_path.parent().unwrap().to_path_buf());
        compiler_config.translation_domain =
            Some(testcase.absolute_path.file_stem().unwrap().to_str().unwrap().to_string());
    }
    if source.contains("//embed-textures") {
        compiler_config.embed_resources = EmbedResourcesKind::EmbedTextures;
    }
    if source.contains("//no-default-translation-context") {
        compiler_config.default_translation_context =
            i_slint_compiler::DefaultTranslationContext::None;
    }
    let (root_component, diag, loader) = i_slint_compiler::poll_ready(compile_source(
        &i_slint_compiler::source_path::SourcePath::new(&testcase.absolute_path),
        source.clone(),
        BuildDiagnostics::default(),
        compiler_config,
    ));

    if diag.has_errors() {
        let vec = diag.to_string_vec();
        return Err(vec.join("\n").into());
    }

    let mut generated_cpp: Vec<u8> = Vec::new();

    generator::generate(
        output_format,
        &mut generated_cpp,
        None,
        &root_component,
        &loader.compiler_config,
    )?;

    if diag.has_errors() {
        let vec = diag.to_string_vec();
        return Err(vec.join("\n").into());
    }

    // Remove the `#pragma once` as this is not going to be included and would produce a warning
    // when compiling the generated code.
    let hash_pos = generated_cpp.iter().position(|&b| b == b'#').unwrap();
    assert_eq!(&generated_cpp[hash_pos..hash_pos + 12], b"#pragma once");
    generated_cpp.drain(hash_pos..hash_pos + 12);

    generated_cpp.write_all(
        br"
#ifdef NDEBUG
#undef NDEBUG
#endif
#include <assert.h>
#include <cmath>
#include <iostream>
#include <private/slint_tests_helpers.h>
namespace slint_testing = slint::private_api::testing;
",
    )?;
    generated_cpp.write_all(b"int main() {\n    slint::testing::init();\n")?;
    generated_cpp
        .write_all(b"    slint::cbindgen_private::slint_testing_configure_test_fonts();\n")?;
    for x in test_driver_lib::extract_test_functions(&source).filter(|x| x.language_id == "cpp") {
        if let Some(name) = x.name {
            writeln!(generated_cpp, "  std::cerr << \"test block: {name}\\n\";")?;
        }
        write!(generated_cpp, "  {{\n    {}\n  }}\n", x.source.replace("\n", "\n    "))?;
    }
    generated_cpp.write_all(b"}\n")?;

    //println!("CODE: {}", String::from_utf8(generated_cpp.clone())?);

    let mut cpp_file = tempfile::Builder::new().suffix(".cpp").tempfile()?;

    cpp_file.write(&generated_cpp).map_err(|err| format!("Error writing generated code: {err}"))?;
    cpp_file
        .as_file()
        .sync_all()
        .map_err(|err| format!("Error flushing generated code to disk: {err}"))?;

    let cpp_file = cpp_file.into_temp_path();

    let slint_cpp = slint_cpp();
    let compiler = cc::Build::new()
        .cargo_metadata(false)
        .cpp(true)
        .opt_level_str(env!("OPT_LEVEL"))
        .target(env!("TARGET"))
        .host(env!("HOST"))
        .include(&slint_cpp.include_dir)
        .include(concat!(env!("SLINT_CPP_DIR"), "/include"))
        .try_get_compiler()?;

    let mut compiler_command = compiler.to_command();

    let binary_path = cpp_file.with_extension(std::env::consts::EXE_EXTENSION);

    let keep_temp_files = std::env::var("KEEP_TEMP_FILES").is_ok();

    let binary_path = scopeguard::guard(binary_path, |path| {
        if !keep_temp_files {
            std::fs::remove_file(path).unwrap_or(());
        }
    });

    compiler_command.arg(&*cpp_file);

    if keep_temp_files {
        println!(
            "Leaving temporary files behind for {} : source {} binary {}",
            testcase.absolute_path.display(),
            cpp_file.display(),
            binary_path.display()
        );
        cpp_file.keep()?;
    }

    if compiler.is_like_clang() || compiler.is_like_gnu() {
        compiler_command.args(GNU_COMMON_ARGS);
        compiler_command.arg("-Werror").arg("-Wall").arg("-Wextra");
        if let Some(prelude) = precompiled_header(&compiler) {
            compiler_command.arg("-include").arg(prelude);
            // vtable.h turns this warning off with a pragma, but the compilers
            // don't replay the diagnostic state recorded in the precompiled
            // header.
            compiler_command.arg("-Wno-invalid-offsetof");
        }
        compiler_command.arg("-L").arg(&slint_cpp.lib_dir);
        compiler_command.arg("-lslint_cpp");
        compiler_command.arg("-o").arg(&*binary_path);

        if let Some(x) = source.find("gcc-args:") {
            for arg in source[x..].split_once(':').unwrap().1.split_once('\n').unwrap().0.split(' ')
            {
                if !arg.is_empty() {
                    compiler_command.arg(arg);
                }
            }
        }
    } else if compiler.is_like_msvc() {
        compiler_command.arg("/std:c++20");
        if let Some(prelude) = precompiled_header(&compiler) {
            let dir = prelude.parent().unwrap();
            compiler_command.arg(format!("/I{}", dir.display()));
            compiler_command.arg("/FIprelude.h");
            compiler_command.arg("/Yuprelude.h");
            compiler_command.arg(format!("/Fp{}", prelude.with_extension("pch").display()));
            // The object compiled along with the precompiled header holds its
            // definitions and must be linked into every user.
            compiler_command.arg(dir.join("prelude.obj"));
        }
        compiler_command.arg("/link").arg(slint_cpp.lib_dir.join("slint_cpp.dll.lib"));
        let mut out_arg = std::ffi::OsString::from("/OUT:");
        out_arg.push(&*binary_path);
        compiler_command.arg(out_arg);
    }

    let output = compiler_command.output()?;
    print!("{}", String::from_utf8_lossy(output.stderr.as_ref()));
    if !output.status.success() {
        print!("{}", String::from_utf8_lossy(output.stdout.as_ref()));
        return Err("C++ Compilation error (see stdout)".to_owned().into());
    }

    let mut cmd;
    if std::env::var("USE_VALGRIND").is_ok() {
        cmd = std::process::Command::new("valgrind");
        cmd.arg("--exit-on-first-error=yes");
        cmd.arg("--error-exitcode=1");
        cmd.arg("--num-callers=50");
        cmd.arg(binary_path.deref());
    } else if std::env::var("USE_LLDB").is_ok() {
        cmd = std::process::Command::new("rust-lldb");
        cmd.args(["--one-line-on-crash", "bt\nexit 1"]);
        cmd.args(["--one-line", "run"]);
        cmd.arg("-Q");
        cmd.arg("-b");
        cmd.arg("-f");
        cmd.arg(binary_path.deref());
    } else {
        cmd = std::process::Command::new(binary_path.deref());
    }

    let output = cmd
        .envs(library_search_path_env_with(&slint_cpp.lib_dir))
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .map_err(|err| format!("Error launching testcase binary: {err}"))?
        .wait_with_output()
        .map_err(|err| format!("Test case could not be run: {err}"))?;

    if !output.status.success() {
        print!("{}", String::from_utf8_lossy(output.stdout.as_ref()));
        print!("{}", String::from_utf8_lossy(output.stderr.as_ref()));
        if let Some(exit_code) = output.status.code() {
            return Err(format!("Test case exited with non-zero code: {exit_code}").into());
        } else {
            return Err("Test case exited by signal".into());
        }
    }

    Ok(())
}

/// The headers included by every generated test program. Compiling them once
/// into a precompiled header roughly halves the compilation time of each test.
const PCH_PRELUDE: &str = r"#include <array>
#include <limits>
#include <slint.h>
#ifdef SLINT_FEATURE_LIVE_PREVIEW
#include <private/slint_live_preview.h>
#endif
#include <assert.h>
#include <cmath>
#include <iostream>
#include <private/slint_tests_helpers.h>
";

/// Build the precompiled header once per process, and return the path of the
/// prelude header. Returns None for compilers without precompiled header
/// support. When building the header fails, abort the process: the headers
/// are broken, so every test would fail with the same error.
fn precompiled_header(compiler: &cc::Tool) -> Option<&'static std::path::Path> {
    static PCH: std::sync::OnceLock<Option<std::path::PathBuf>> = std::sync::OnceLock::new();
    PCH.get_or_init(|| {
        if !compiler.is_like_gnu() && !compiler.is_like_clang() && !compiler.is_like_msvc() {
            return None;
        }
        Some(or_exit(build_precompiled_header(compiler), "Could not build the precompiled header"))
    })
    .as_deref()
}

/// The flags of the tests and of their precompiled header, which must match.
/// ESP-IDF builds without RTTI by default.
const GNU_COMMON_ARGS: &[&str] = if cfg!(feature = "live-preview") {
    &["-std=c++20", "-g"]
} else {
    &["-std=c++20", "-g", "-fno-rtti"]
};

fn build_precompiled_header(compiler: &cc::Tool) -> Result<std::path::PathBuf, String> {
    // OUT_DIR is per-configuration, so eg the normal and live-preview builds
    // can't pick up each other's precompiled header.
    let dir = std::path::Path::new(env!("OUT_DIR")).join("pch");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let prelude = dir.join("prelude.h");
    std::fs::write(&prelude, PCH_PRELUDE).map_err(|e| e.to_string())?;
    let mut command = compiler.to_command();
    if compiler.is_like_msvc() {
        // MSVC compiles a stub source that includes the prelude; the tests use
        // the result with /Yu and /Fp.
        let pch_source = dir.join("prelude_pch.cpp");
        std::fs::write(&pch_source, "#include \"prelude.h\"\n").map_err(|e| e.to_string())?;
        command.arg("/std:c++20");
        command.arg(format!("/I{}", dir.display()));
        command.arg("/Ycprelude.h");
        command.arg(format!("/Fp{}", prelude.with_extension("pch").display()));
        command.arg(format!("/Fo{}", dir.join("prelude.obj").display()));
        command.arg("/c").arg(&pch_source);
    } else {
        // With `-include prelude.h`, gcc loads prelude.h.gch and clang loads
        // prelude.h.pch when the file exists.
        let output = prelude.with_extension(if compiler.is_like_gnu() { "h.gch" } else { "h.pch" });
        command
            .args(GNU_COMMON_ARGS)
            .args(["-x", "c++-header"])
            .arg(&prelude)
            .arg("-o")
            .arg(&output);
    }
    let output = command.output().map_err(|e| e.to_string())?;
    if !output.status.success() {
        return Err(format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        ));
    }
    Ok(prelude)
}

struct SlintCpp {
    lib_dir: std::path::PathBuf,
    include_dir: std::path::PathBuf,
}

fn slint_cpp() -> &'static SlintCpp {
    static SLINT_CPP: std::sync::OnceLock<SlintCpp> = std::sync::OnceLock::new();
    SLINT_CPP.get_or_init(|| or_exit(build_slint_cpp(), "Could not build slint-cpp"))
}

fn build_slint_cpp() -> Result<SlintCpp, String> {
    let mut features = vec!["testing", "std", "experimental", "system-tray"];
    if cfg!(feature = "backend-qt") {
        features.push("backend-qt");
    }
    if cfg!(feature = "live-preview") {
        features.push("live-preview");
    }
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let mut command = std::process::Command::new(cargo);
    command
        .args(["rustc", "--lib", "--crate-type=cdylib", "--message-format=json-render-diagnostics"])
        .args(["--manifest-path", concat!(env!("SLINT_CPP_DIR"), "/Cargo.toml")])
        .args(["--locked", "--no-default-features"])
        .arg(format!("--features={}", features.join(",")))
        // Keep the headers in the build script's OUT_DIR, see api/cpp/build.rs.
        .env_remove("SLINT_GENERATED_INCLUDE_DIR")
        .stderr(std::process::Stdio::inherit());
    if env!("PROFILE") == "release" {
        command.arg("--release");
    }
    if env!("TARGET") != env!("HOST") {
        command.arg(concat!("--target=", env!("TARGET")));
    }
    let output = command.output().map_err(|e| format!("Error running cargo: {e}"))?;
    if !output.status.success() {
        return Err("cargo failed to build slint-cpp".into());
    }

    let mut out_dirs = std::collections::HashMap::new();
    for line in String::from_utf8_lossy(&output.stdout).lines() {
        let Ok(message) = serde_json::from_str::<serde_json::Value>(line) else { continue };
        let package_id = message["package_id"].as_str().unwrap_or_default().to_string();
        match message["reason"].as_str() {
            Some("build-script-executed") => {
                out_dirs
                    .insert(package_id, message["out_dir"].as_str().map(std::path::PathBuf::from));
            }
            Some("compiler-artifact") if message["target"]["name"] == "slint_cpp" => {
                let lib_name = format!(
                    "{}slint_cpp{}",
                    std::env::consts::DLL_PREFIX,
                    std::env::consts::DLL_SUFFIX
                );
                let lib_dir = message["filenames"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|file| file.as_str().map(std::path::Path::new))
                    .find(|file| file.ends_with(&lib_name))
                    .and_then(std::path::Path::parent)
                    .ok_or_else(|| format!("cargo didn't report {lib_name}"))?;
                let out_dir = out_dirs
                    .remove(&package_id)
                    .flatten()
                    .ok_or("cargo didn't report the slint-cpp build script")?;
                return Ok(SlintCpp {
                    lib_dir: lib_dir.to_path_buf(),
                    include_dir: out_dir.join("generated_include"),
                });
            }
            _ => {}
        }
    }
    Err("cargo didn't report the slint-cpp library".into())
}

fn or_exit<T>(result: Result<T, String>, context: &str) -> T {
    result.unwrap_or_else(|message| {
        // Write to the real stderr: the test harness's output capture
        // would swallow the message when the process exits.
        let _ = writeln!(std::io::stderr(), "{message}\n{context}");
        std::process::exit(1);
    })
}

fn library_search_path_env_with(
    value_to_prepend: &std::path::Path,
) -> impl IntoIterator<Item = (&'static str, String)> {
    let (var, separator) = if cfg!(target_os = "windows") {
        ("PATH", ';')
    } else if cfg!(target_os = "macos") {
        ("DYLD_FALLBACK_LIBRARY_PATH", ':')
    } else {
        ("LD_LIBRARY_PATH", ':')
    };

    std::iter::once((
        var,
        format!(
            "{}{separator}{}",
            value_to_prepend.display(),
            std::env::var(var).unwrap_or_default()
        ),
    ))
}
