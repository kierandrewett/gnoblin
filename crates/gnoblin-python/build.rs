//! Writes the Python classes of `gnoblin.model`, `gnoblin.std` and `gnoblin.services` into `OUT_DIR`, from the catalogs the generator
//! was built with.

fn main() {
    gnoblin_sdkgen::emit_for_build(&["object-pyo3"]);
}
