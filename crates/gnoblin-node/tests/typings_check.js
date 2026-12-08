// The typings match the addon: every class, function, enum and namespace the package exports at run time, at the root and in `std`
// and `services`, is declared in `index.d.ts`, and every value `index.d.ts` declares is exported.
//
// Run by `just node-sdk-smoke` with NODE_PATH naming the staged home, from `crates/gnoblin-node` (for `typescript`).
const fs = require("node:fs");
const path = require("node:path");
const ts = require("typescript");

const gnoblin = require("gnoblin");
const file = path.join(path.dirname(require.resolve("gnoblin")), "index.d.ts");
const source = ts.createSourceFile(file, fs.readFileSync(file, "utf8"), ts.ScriptTarget.Latest);

// The values a list of statements declares (interfaces and type aliases have none at run time), and the namespaces among them.
function declared(statements) {
    const values = new Map();
    for (const statement of statements) {
        if (
            ts.isClassDeclaration(statement) ||
            ts.isFunctionDeclaration(statement) ||
            ts.isEnumDeclaration(statement)
        ) {
            values.set(statement.name.text, null);
        } else if (ts.isVariableStatement(statement)) {
            for (const declaration of statement.declarationList.declarations) {
                values.set(declaration.name.getText(source), null);
            }
        } else if (ts.isModuleDeclaration(statement) && statement.body && ts.isModuleBlock(statement.body)) {
            values.set(statement.name.text, declared(statement.body.statements));
        }
    }
    return values;
}

const problems = [];
function compare(where, runtime, types) {
    for (const name of Object.keys(runtime)) {
        if (!types.has(name)) {
            problems.push(`${where}${name}: exported by the addon, not declared in index.d.ts`);
        }
    }
    for (const [name, inner] of types) {
        if (!(name in runtime)) {
            problems.push(`${where}${name}: declared in index.d.ts, not exported by the addon`);
        } else if (inner) {
            compare(`${where}${name}.`, runtime[name], inner);
        }
    }
}

const types = declared(source.statements);
compare("", gnoblin, types);
for (const namespace of ["std", "services"]) {
    if (!(types.get(namespace) instanceof Map)) {
        problems.push(`${namespace}: not a namespace in index.d.ts`);
    }
}
if (problems.length > 0) {
    for (const problem of problems) {
        console.error(problem);
    }
    process.exit(1);
}
const count = (values) => [...values.values()].reduce((sum, inner) => sum + (inner ? count(inner) : 1), 0);
console.log(`gnoblin: index.d.ts declares every export of the addon (${count(types)} declarations)`);
