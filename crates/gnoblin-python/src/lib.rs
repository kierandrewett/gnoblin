//! The Python SDK for Gnoblin plugins: the Rust plugin SDK (`crates/gnoblin`) built as the CPython extension module `gnoblin`.
//!
//! The classes are generated from the catalogs at build time (`gnoblin-sdkgen`'s target `object-pyo3`) over the typed Rust API, so a
//! Python plugin calls exactly what a Rust plugin calls. `crates/gnoblin-sdkgen/DESIGN.md` ("The Python and Node classes") says what
//! each kind of class becomes. This file declares the module; [`glue`] holds what the generated classes are written over and [`root`]
//! the plugin's entry.
//!
//! ```python
//! import gnoblin
//!
//! @gnoblin.main
//! def plugin(g: gnoblin.Gnoblin) -> None:
//!     workspace = gnoblin.std.Workspace("main", name="Main")
//!     g.log(f"made {workspace.name()}")
//! ```

mod glue;
mod root;

/// The classes of `gnoblin.model`, at the root of the module.
#[allow(clippy::all, dead_code, unused_imports, unused_mut, unused_variables)]
mod model {
    include!(concat!(env!("OUT_DIR"), "/rust-pyo3/model.rs"));
}

/// The classes of `gnoblin.std`, in `gnoblin.std`.
#[allow(clippy::all, dead_code, unused_imports, unused_mut, unused_variables)]
mod std_lib {
    include!(concat!(env!("OUT_DIR"), "/rust-pyo3/std.rs"));
}

/// The classes of `gnoblin.services`, in `gnoblin.services`.
#[allow(clippy::all, dead_code, unused_imports, unused_mut, unused_variables)]
mod services {
    include!(concat!(env!("OUT_DIR"), "/rust-pyo3/services.rs"));
}

include!(concat!(env!("OUT_DIR"), "/rust-pyo3/module.rs"));

gnoblin_module! {
    #[pymodule_export]
    use crate::glue::{Error, Listener, Opaque, Timing};

    #[pymodule_export]
    use crate::root::{Export, export, main};
}
