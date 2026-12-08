//! Sets up the Node-API link and writes the Node classes of `gnoblin.model`, `gnoblin.std` and `gnoblin.services` into `OUT_DIR`, from
//! the catalogs the generator was built with.

fn main() {
    napi_build::setup();
    gnoblin_sdkgen::emit_for_build(&["object-napi"]);
}
