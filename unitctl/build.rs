//! With the feature "libunit": compiles the C side of `unitctl web` as an
//! external application and links the libunit.a of the FreeUnit named by
//! LIBUNIT_PREFIX, the --prefix that `make libunit-install` installed to.
//! libunit refuses a unitd of any other version, so the version is part of
//! what this binary is.

fn main() {
    println!("cargo:rerun-if-env-changed=LIBUNIT_PREFIX");
    println!("cargo:rerun-if-changed=src/libunit/shim.c");

    #[cfg(feature = "libunit")]
    {
        let prefix = std::env::var("LIBUNIT_PREFIX")
            .expect("the feature \"libunit\" needs LIBUNIT_PREFIX, the prefix of an installed libunit");
        cc::Build::new()
            .file("src/libunit/shim.c")
            .include(format!("{}/include", prefix))
            .compile("unitctl_shim");
        println!("cargo:rustc-link-search=native={}/lib", prefix);
        println!("cargo:rustc-link-lib=static=unit");
    }
}
