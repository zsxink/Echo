import ts from "typescript";
import { expect, test } from "vitest";

function valueModuleReference(statement: ts.Statement): string | undefined {
  if (ts.isImportDeclaration(statement)) {
    const clause = statement.importClause;
    if (clause?.isTypeOnly) return;
    const bindings = clause?.namedBindings;
    if (
      clause &&
      !clause.name &&
      bindings &&
      ts.isNamedImports(bindings) &&
      bindings.elements.length > 0 &&
      bindings.elements.every((element) => element.isTypeOnly)
    ) {
      return;
    }
    if (ts.isStringLiteral(statement.moduleSpecifier)) return statement.moduleSpecifier.text;
  }
  if (ts.isExportDeclaration(statement) && !statement.isTypeOnly) {
    const { exportClause, moduleSpecifier } = statement;
    if (
      exportClause &&
      ts.isNamedExports(exportClause) &&
      exportClause.elements.length > 0 &&
      exportClause.elements.every((element) => element.isTypeOnly)
    ) {
      return;
    }
    if (moduleSpecifier && ts.isStringLiteral(moduleSpecifier)) return moduleSpecifier.text;
  }
}

test("desktop source has no cycles in relative static value imports and re-exports", () => {
  const root = ts.sys.getCurrentDirectory();
  const sourceRoot = `${root}/src`;
  const files = ts.sys
    .readDirectory(sourceRoot, [".ts", ".tsx"], ["**/test/**", "**/*.test.*"])
    .filter((file) => !file.endsWith(".d.ts"));
  expect(files).toContain(`${sourceRoot}/main.tsx`);

  const compilerOptions = { moduleResolution: ts.ModuleResolutionKind.Bundler };
  const moduleCache = ts.createModuleResolutionCache(root, (file) => file, compilerOptions);
  const modules = new Set(files);
  const visited = new Set<string>();
  const active = new Set<string>();
  const cycles: string[] = [];

  function visit(file: string) {
    if (active.has(file)) {
      const path = Array.from(active);
      cycles.push(
        [...path.slice(path.indexOf(file)), file].map((p) => p.slice(root.length + 1)).join(" → "),
      );
      return;
    }
    if (visited.has(file)) return;
    visited.add(file);
    active.add(file);

    const source = ts.createSourceFile(file, ts.sys.readFile(file) ?? "", ts.ScriptTarget.Latest);
    for (const statement of source.statements) {
      const specifier = valueModuleReference(statement);
      if (!specifier || !specifier.startsWith(".")) continue;
      const resolved = ts.resolveModuleName(specifier, file, compilerOptions, ts.sys, moduleCache);
      const target = resolved.resolvedModule?.resolvedFileName;
      if (target && modules.has(target)) visit(target);
    }
    active.delete(file);
  }

  files.forEach(visit);
  expect(cycles).toEqual([]);
});
