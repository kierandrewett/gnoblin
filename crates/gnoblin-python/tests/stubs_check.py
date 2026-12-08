"""The type stubs match the module: every class and function `gnoblin`, `gnoblin.std` and `gnoblin.services` have at run time is
declared in the stubs `maturin generate-stubs` wrote, and the stubs declare nothing the module lacks. `gnoblin.Error` is declared
with its `code` and `target`: staging writes it before the module `__getattr__` pyo3 ends the stub with for the names it cannot
describe (`xtask/src/stage.rs`).

Run by `just python-sdk-smoke` on the staged home, whose stub package is `gnoblin-stubs`: `python stubs_check.py HOME`.
"""

import ast
import inspect
import pathlib
import sys

import gnoblin

MODULES = {"gnoblin": gnoblin, "gnoblin.std": gnoblin.std, "gnoblin.services": gnoblin.services}


def declared(stubs: pathlib.Path) -> dict[str, set[str]]:
    """The classes, functions and names each stub file declares, by the module it stands for (`gnoblin-stubs/std.pyi` is
    `gnoblin.std`)."""
    names: dict[str, set[str]] = {}
    for path in sorted(stubs.rglob("*.pyi")):
        parts = list(path.relative_to(stubs).with_suffix("").parts)
        parts[0] = parts[0].removesuffix("-stubs")
        if parts[-1] == "__init__":
            parts.pop()
        tree = ast.parse(path.read_text(), str(path))
        found = names.setdefault(".".join(parts), set())
        for node in tree.body:
            if isinstance(node, (ast.ClassDef, ast.FunctionDef, ast.AsyncFunctionDef)):
                found.add(node.name)
            elif isinstance(node, ast.AnnAssign) and isinstance(node.target, ast.Name):
                found.add(node.target.id)
    return names


def error_fields(stubs: pathlib.Path) -> set[str]:
    """The attributes the stub of `gnoblin.Error` declares; none when there is no such stub."""
    path = stubs / "gnoblin-stubs" / "__init__.pyi"
    if not path.is_file():
        return set()
    for node in ast.parse(path.read_text(), str(path)).body:
        if isinstance(node, ast.ClassDef) and node.name == "Error":
            fields = (item.target for item in node.body if isinstance(item, ast.AnnAssign))
            return {field.id for field in fields if isinstance(field, ast.Name)}
    return set()


def present(module: object) -> set[str]:
    """The public classes and functions `module` has at run time."""
    return {
        name
        for name, value in vars(module).items()
        if not name.startswith("_") and (inspect.isclass(value) or inspect.isbuiltin(value) or inspect.isfunction(value))
    }


def main() -> int:
    stubs = pathlib.Path(sys.argv[1])
    names = declared(stubs)
    problems = []
    for module_name, module in MODULES.items():
        if module_name not in names:
            problems.append(f"{module_name}: no stub file under {stubs} (found {sorted(names)})")
            continue
        runtime = present(module)
        for name in sorted(runtime - names[module_name]):
            problems.append(f"{module_name}.{name}: in the module, not in its stub")
        for name in sorted(names[module_name] - runtime - {"Incomplete", "__getattr__"}):
            if not hasattr(module, name):
                problems.append(f"{module_name}.{name}: in the stub, not in the module")
    if missing := {"code", "target"} - error_fields(stubs):
        problems.append(f"gnoblin.Error: the stub does not declare {sorted(missing)}")
    for problem in problems:
        print(problem, file=sys.stderr)
    if problems:
        return 1
    counted = ", ".join(f"{name} {len(present(module))}" for name, module in MODULES.items())
    print(f"gnoblin: the stubs declare every class and function of the module ({counted})")
    return 0


if __name__ == "__main__":
    sys.exit(main())
