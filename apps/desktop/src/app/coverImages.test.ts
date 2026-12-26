/**
 * Every cover image decodes lazily, and no surface asks for the original
 * artwork tier (design §2.4).
 *
 * A library grid renders hundreds of covers at once, and an eager decode of
 * the whole grid is what kept the renderer busy between frames. The
 * assertion walks the AST rather than the text, so a comment that mentions
 * `<img>` cannot pass or fail the check by accident.
 */

import ts from "typescript";
import { describe, expect, it } from "vitest";

const root = ts.sys.getCurrentDirectory();
const sourceRoot = `${root}/src`;

/** The production sources (tests are excluded: they assert, they do not ship). */
function productionSources(): string[] {
  return ts.sys
    .readDirectory(sourceRoot, [".ts", ".tsx"], ["**/test/**", "**/*.test.*"])
    .filter((file) => !file.endsWith(".d.ts"));
}

interface ImgElement {
  readonly file: string;
  readonly attributes: ReadonlySet<string>;
}

/** Every `<img>` element in the production sources, with its attribute names. */
function imgElements(): ImgElement[] {
  const found: ImgElement[] = [];
  for (const file of productionSources()) {
    const text = ts.sys.readFile(file) ?? "";
    const source = ts.createSourceFile(
      file,
      text,
      ts.ScriptTarget.Latest,
      true,
      file.endsWith(".tsx") ? ts.ScriptKind.TSX : ts.ScriptKind.TS,
    );
    const visit = (node: ts.Node): void => {
      if (ts.isJsxOpeningElement(node) || ts.isJsxSelfClosingElement(node)) {
        if (node.tagName.getText(source) === "img") {
          const attributes = new Set<string>();
          for (const property of node.attributes.properties) {
            if (ts.isJsxAttribute(property)) attributes.add(property.name.getText(source));
          }
          found.push({ file: file.slice(root.length + 1), attributes });
        }
      }
      ts.forEachChild(node, visit);
    };
    visit(source);
  }
  return found;
}

describe("the cover images", () => {
  it("every <img> loads lazily and decodes asynchronously", () => {
    const images = imgElements();
    // The app really does render covers — a check that found none would pass
    // vacuously.
    expect(images.length).toBeGreaterThan(0);
    const offenders = images
      .filter((image) => !image.attributes.has("loading") || !image.attributes.has("decoding"))
      .map((image) => image.file);
    expect(offenders).toEqual([]);
  });

  it("no production surface asks for the original artwork tier", () => {
    const offenders: string[] = [];
    for (const file of productionSources()) {
      const text = ts.sys.readFile(file) ?? "";
      for (const match of text.matchAll(/assetUrl\(\s*[^)]*?["']original["']/g)) {
        offenders.push(`${file.slice(root.length + 1)}: ${match[0]}`);
      }
    }
    expect(offenders).toEqual([]);
  });
});
