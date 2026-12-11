//! Builds Cyclone DDS from the vendored sources and generates its bindings.

use std::path::{Path, PathBuf};

use super::{BuildError, Target, env};

/// Causes of errors while preparing the vendored library.
#[derive(Debug)]
pub enum VendoringError {
    /// A filesystem operation failed.
    Io(std::io::Error),
    /// A source path was outside the vendored source directory.
    StripPrefix(std::path::StripPrefixError),
}

fn for_each_file(
    path: &Path,
    f: &impl Fn(&Path) -> Result<(), BuildError>,
) -> Result<(), BuildError> {
    for entry in std::fs::read_dir(path).map_err(|source| BuildError::Vendoring {
        message: format!("failed to read directory: {}", path.display()),
        source: VendoringError::Io(source),
    })? {
        let entry = entry.map_err(|source| BuildError::Vendoring {
            message: "encountered invalid directory entry".to_string(),
            source: VendoringError::Io(source),
        })?;
        if entry
            .file_type()
            .map_err(|source| BuildError::Vendoring {
                message: "unable to determine file type for directory entry".to_string(),
                source: VendoringError::Io(source),
            })?
            .is_dir()
        {
            for_each_file(&entry.path(), f)?;
        } else {
            f(&entry.path())?;
        }
    }
    Ok(())
}

pub(super) fn generate_bindings(
    mut bindgen: bindgen::Builder,
    target: &Target,
) -> Result<bindgen::Bindings, BuildError> {
    // Build Cyclone DDS from vendored sources.
    println!("cargo:rerun-if-changed=vendor/cyclonedds-c");
    let cyclonedds_c_out_path = PathBuf::from(env("OUT_DIR")?).join("cyclonedds-c-build");

    let tempdir = tempfile::tempdir().map_err(|source| BuildError::Vendoring {
        message: "failed to create tempdir".to_string(),
        source: VendoringError::Io(source),
    })?;

    let original_vendored_src = Path::new("vendor/cyclonedds-c");
    let tempdir_vendored_src = tempdir.path().join("cyclonedds-c-src");

    for_each_file(original_vendored_src, &|path| {
        let relative =
            path.strip_prefix(original_vendored_src)
                .map_err(|source| BuildError::Vendoring {
                    message: format!(
                        "could not strip prefix: {} from {}",
                        path.display(),
                        original_vendored_src.display()
                    ),
                    source: VendoringError::StripPrefix(source),
                })?;
        let destination = tempdir_vendored_src.join(relative);
        std::fs::create_dir_all(destination.parent().unwrap()).map_err(|source| {
            BuildError::Vendoring {
                message: format!("could not create directory for {}", destination.display()),
                source: VendoringError::Io(source),
            }
        })?;
        std::fs::copy(path, &destination).map_err(|source| BuildError::Vendoring {
            message: format!(
                "could not copy sources from {} to {}",
                path.display(),
                destination.display()
            ),
            source: VendoringError::Io(source),
        })?;
        Ok(())
    })?;

    let cross_compiling = env("HOST")? != env("TARGET")?;

    if cross_compiling && target.os == "windows" {
        // Fixup cross-compile issues when targeting Windows.
        let cmakelists = tempdir_vendored_src.join("CMakeLists.txt");
        let contents =
            std::fs::read_to_string(&cmakelists).map_err(|source| BuildError::Vendoring {
                message: format!(
                    "could not read CMakeLists.txt from tempdir: {}",
                    cmakelists.display()
                ),
                source: VendoringError::Io(source),
            })?;
        let patched = contents.replace("include(CMakeCPack.cmake)", "");

        std::fs::write(&cmakelists, patched).map_err(|source| BuildError::Vendoring {
            message: format!(
                "could not write cross-compile changes to {}",
                cmakelists.display()
            ),
            source: VendoringError::Io(source),
        })?;
    }

    let mut cyclonedds_cmake = cmake::Config::new(&tempdir_vendored_src);
    let mut cyclonedds_cmake = cyclonedds_cmake.out_dir(&cyclonedds_c_out_path);

    cyclonedds_cmake = cyclonedds_cmake
        .out_dir(&cyclonedds_c_out_path)
        .define("BUILD_SHARED_LIBS", "OFF")
        .define("BUILD_IDLC", "OFF")
        .define("BUILD_DDSPERF", "OFF")
        .define("ENABLE_SSL", "NO")
        .define("ENABLE_SECURITY", "NO")
        .define("CMAKE_INSTALL_LIBDIR", "lib")
        // NOTE: this is to keep the symbols when building with `--release`.
        .define("ENABLE_LTO", "NO");

    if cross_compiling {
        cyclonedds_cmake = cyclonedds_cmake.define("CMAKE_CROSSCOMPILING", "ON");
    }

    let cyclonedds_c = cyclonedds_cmake.build();

    // Fix rebuilds of the -sys crate.
    let time = cyclonedds_c_out_path
        .metadata()
        .and_then(|metadata| metadata.created())
        .unwrap_or(std::time::UNIX_EPOCH);
    let times = std::fs::FileTimes::new().set_modified(time);
    for_each_file(&cyclonedds_c_out_path.join("include"), &|path| {
        std::fs::set_times(path, times).map_err(|source| BuildError::Vendoring {
            message: format!(
                "could not reset mtime (to reduce rebuilds) on {}",
                path.display()
            ),
            source: VendoringError::Io(source),
        })
    })?;

    println!(
        "cargo:rustc-link-search={}",
        cyclonedds_c.join("lib").display()
    );
    bindgen = bindgen.clang_arg(format!("-I{}", cyclonedds_c.join("include").display()));

    // Prepare the bindings.
    bindgen
        .generate()
        .map_err(|source| BuildError::Bindgen { source })
}
