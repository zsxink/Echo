import { readFileSync } from "node:fs";
import { afterEach, beforeEach, describe, expect, it } from "vitest";

import browserEntry from "../../e2e/e2e-entry.tsx?raw";
import mainEntry from "../main.tsx?raw";
import notchEntry from "../notch.tsx?raw";

const selectionCss = readFileSync("src/styles/selection.css", "utf8");

describe("desktop text selection policy", () => {
  let style: HTMLStyleElement;
  let fixture: HTMLElement;

  beforeEach(() => {
    style = document.createElement("style");
    style.textContent = selectionCss;
    document.head.append(style);
    fixture = document.createElement("div");
    fixture.innerHTML = `
      <button id="regular">普通按钮</button>
      <input id="search" type="search" value="搜索关键词">
      <textarea id="editor">编辑内容</textarea>
      <div id="editable" contenteditable="true">可编辑内容</div>
      <div id="plaintext" contenteditable="plaintext-only">纯文本编辑</div>
      <div id="not-editable" contenteditable="false">普通文本</div>
      <pre id="diagnostic" data-selectable-text>可复制诊断</pre>
    `;
    document.body.append(fixture);
  });

  afterEach(() => {
    style.remove();
    fixture.remove();
  });

  it("loads the same selection policy in both desktop windows", () => {
    for (const source of [browserEntry, mainEntry, notchEntry]) {
      expect(source).toMatch(/import "[^"]*\/styles\/selection\.css";/);
    }
  });

  it("blocks ordinary UI selection but opts editors and copyable text back in", () => {
    // jsdom's getComputedStyle does not expose user-select. Match the rules
    // in the parsed stylesheet; browser automation covers the used values.
    const selection = (selector: string) => {
      const element = document.querySelector(selector)!;
      return Array.from(style.sheet!.cssRules)
        .filter((rule): rule is CSSStyleRule => rule instanceof CSSStyleRule)
        .filter((rule) => element.matches(rule.selectorText))
        .at(-1)
        ?.style.getPropertyValue("user-select");
    };
    expect(selection("body")).toBe("none");
    for (const selector of ["#search", "#editor", "#editable", "#plaintext", "#diagnostic"]) {
      expect(selection(selector)).toBe("text");
    }
    // An unstyled child takes the ancestor's used value in the browser.
    for (const selector of ["#regular", "#not-editable"]) {
      expect(selection(selector)).not.toBe("text");
    }
  });
});
