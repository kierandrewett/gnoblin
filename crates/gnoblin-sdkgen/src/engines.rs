//! The engines the generated script runtimes run in, for the tests: QuickJS (`rquickjs`, the engine `gnoblin-js` runs `object_base.js`
//! and the generated classes in) and the embedded CPython (`pyo3`, as `gnoblin-runtime-python` embeds it). A check runs in this process
//! and never skips: a missing engine is a build failure, not a passed test.

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use pyo3::prelude::*;
use pyo3::types::PyModule;
use rquickjs::loader::{ImportAttributes, Loader, Resolver};
use rquickjs::{CatchResultExt, Context, Ctx, Module, Runtime};

/// The files of a check: a relative import (`./object_base.mjs`) is the file of that name beside the module that imports it.
struct Files;

impl Resolver for Files {
    fn resolve<'js>(
        &mut self,
        _ctx: &Ctx<'js>,
        base: &str,
        name: &str,
        _attributes: Option<ImportAttributes<'js>>,
    ) -> rquickjs::Result<String> {
        let relative = name
            .strip_prefix("./")
            .ok_or_else(|| rquickjs::Error::new_resolving(base, name))?;
        let dir = Path::new(base).parent().map_or_else(PathBuf::new, Path::to_path_buf);
        Ok(dir.join(relative).display().to_string())
    }
}

impl Loader for Files {
    fn load<'js>(
        &mut self,
        ctx: &Ctx<'js>,
        path: &str,
        _attributes: Option<ImportAttributes<'js>>,
    ) -> rquickjs::Result<Module<'js>> {
        Module::declare(ctx.clone(), path, std::fs::read(path)?)
    }
}

/// What the ES module `entry` logs with `console.log`, a line each, run to its end (top-level `await` and the jobs it queues included).
///
/// # Panics
///
/// The module throws, or a module it imports does not load: the panic says the exception and its stack.
pub(crate) fn quickjs(entry: &Path) -> String {
    let runtime = Runtime::new().expect("a QuickJS runtime");
    runtime.set_loader(Files, Files);
    let context = Context::full(&runtime).expect("a QuickJS context");
    context.with(|ctx| {
        ctx.eval::<(), _>(
            "globalThis.__logged = []; globalThis.console = { log: (...parts) => __logged.push(parts.join(' ')) };",
        )
        .expect("the console");
        let source = std::fs::read(entry).expect("the module");
        Module::evaluate(ctx.clone(), entry.display().to_string(), source)
            .and_then(|promise| promise.finish::<()>())
            .catch(&ctx)
            .unwrap_or_else(|error| panic!("{} threw in QuickJS: {error}", entry.display()));
        ctx.eval::<String, _>("__logged.join('\\n')").expect("the log")
    })
}

/// Whether `source` compiles as an ES module in QuickJS, or the error that says why not. QuickJS asks for the modules it imports as
/// it compiles; each is answered with an empty module, since only `source` is checked.
pub(crate) fn quickjs_compiles(name: &str, source: &str) -> Result<(), String> {
    struct Empty;
    impl Resolver for Empty {
        fn resolve<'js>(
            &mut self,
            _ctx: &Ctx<'js>,
            _base: &str,
            name: &str,
            _attributes: Option<ImportAttributes<'js>>,
        ) -> rquickjs::Result<String> {
            Ok(name.to_owned())
        }
    }
    impl Loader for Empty {
        fn load<'js>(
            &mut self,
            ctx: &Ctx<'js>,
            path: &str,
            _attributes: Option<ImportAttributes<'js>>,
        ) -> rquickjs::Result<Module<'js>> {
            Module::declare(ctx.clone(), path, "")
        }
    }
    let runtime = Runtime::new().expect("a QuickJS runtime");
    runtime.set_loader(Empty, Empty);
    let context = Context::full(&runtime).expect("a QuickJS context");
    context.with(|ctx| {
        Module::declare(ctx.clone(), name, source)
            .map(drop)
            .catch(&ctx)
            .map_err(|error| error.to_string())
    })
}

/// One interpreter serves every check of the process, and its `sys.path` and `sys.modules` are its own: the checks take turns.
static PYTHON: Mutex<()> = Mutex::new(());

/// The driver of a check: runs a script as `__main__` with a directory first on `sys.path`, and forgets every module the script
/// imported, so the next check imports its own files of the same names.
const DRIVER: &std::ffi::CStr = cr#"
import ast, contextlib, io, runpy, sys, traceback

def run(path, script):
    before = set(sys.modules)
    sys.path.insert(0, path)
    sys.dont_write_bytecode = True
    out = io.StringIO()
    ok = True
    try:
        with contextlib.redirect_stdout(out):
            runpy.run_path(script, run_name="__main__")
    except SystemExit as stop:
        ok = stop.code in (None, 0)
    except BaseException:
        ok = False
        out.write(traceback.format_exc())
    finally:
        sys.path.remove(path)
        for name in set(sys.modules) - before:
            del sys.modules[name]
    return ok, out.getvalue()

def parses(path):
    try:
        with open(path, encoding="utf-8") as source:
            ast.parse(source.read(), path)
        return True, ""
    except SyntaxError:
        return False, traceback.format_exc()
"#;

fn driver(work: impl FnOnce(&Bound<'_, PyModule>) -> PyResult<(bool, String)>) -> Result<String, String> {
    let _turn = PYTHON.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    Python::initialize();
    Python::attach(|py| {
        let module = PyModule::from_code(py, DRIVER, c"gnoblin_sdkgen_driver.py", c"gnoblin_sdkgen_driver")
            .map_err(|error| error.to_string())?;
        match work(&module) {
            Ok((true, out)) => Ok(out),
            Ok((false, out)) => Err(out),
            Err(error) => Err(error.to_string()),
        }
    })
}

/// What `script` prints, run in the embedded CPython with `path` first on `sys.path`.
///
/// # Panics
///
/// The script raises, or exits with a code that is not zero: the panic has what it printed and the traceback.
pub(crate) fn cpython(path: &Path, script: &Path) -> String {
    driver(|module| {
        module
            .call_method1("run", (path.display().to_string(), script.display().to_string()))?
            .extract()
    })
    .unwrap_or_else(|failure| panic!("{} failed in CPython:\n{failure}", script.display()))
}

/// Whether the Python file `path` parses, or the traceback that says why not.
pub(crate) fn cpython_parses(path: &Path) -> Result<(), String> {
    driver(|module| module.call_method1("parses", (path.display().to_string(),))?.extract()).map(drop)
}
