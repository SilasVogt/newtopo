// Run with: node --test tools/site-release.test.cjs (no dependencies).
const assert = require("node:assert/strict");
const { readFileSync } = require("node:fs");
const { resolve } = require("node:path");
const { test } = require("node:test");
const { runInNewContext } = require("node:vm");

const html = readFileSync(resolve(__dirname, "../site/index.html"), "utf8");
const script = readFileSync(resolve(__dirname, "../site/main.js"), "utf8");
const fallback = "https://github.com/SilasVogt/newtopo/releases/latest";
const formats = [
  "windows-x64-setup.exe", "macos-arm64.dmg", "linux-x86_64.AppImage",
  "windows-x64.zip", "linux-amd64.deb", "linux-x86_64.tar.gz",
];
const release = {
  tag_name: "v9.8.7", draft: false, prerelease: false,
  assets: formats.map((format) => ({
    name: `newtopo-9.8.7-${format}`, state: "uploaded",
    browser_download_url: `https://github.com/SilasVogt/newtopo/releases/download/v9.8.7/newtopo-9.8.7-${format}`,
  })),
};

async function render(fetchResult = async () => ({ ok: true, json: async () => release })) {
  const label = { textContent: html.match(/data-release-version>([^<]+)</)[1] };
  const links = [...html.matchAll(/data-release-asset="([^"]+)" href="([^"]+)"/g)]
    .map(([, format, href]) => ({ dataset: { releaseAsset: format }, href }));
  const requests = [];
  // Only the download DOM is present. The other enhancements exit normally.
  runInNewContext(script, {
    document: {
      querySelector: (selector) => selector === "[data-release-version]" ? label : null,
      querySelectorAll: (selector) => selector === "[data-release-asset]" ? links : [],
      getElementById: () => null,
    },
    navigator: {}, window: {},
    fetch: (...args) => { requests.push(args); return fetchResult(); },
  });
  await new Promise(setImmediate);
  return { label, links, requests };
}

function assertFallback({ label, links }) {
  assert.equal(label.textContent, "The latest build");
  assert.equal(links.length, 6);
  assert.ok(links.every((link) => link.href === fallback));
}

test("static HTML works without JavaScript and has no release version", async () => {
  assertFallback(await render(async () => ({ ok: false })));
  assert.doesNotMatch(html, /Version \d|\bv\d+\.\d+|releases\/download\//);
});

test("published stable release fills the label and all six package links", async () => {
  const { label, links, requests } = await render();
  assert.equal(label.textContent, "Version 9.8.7");
  assert.deepEqual(links.map((link) => link.href), release.assets.map((a) => a.browser_download_url));
  assert.equal(requests.length, 1);
  assert.equal(requests[0][0], "https://api.github.com/repos/SilasVogt/newtopo/releases/latest");
  assert.equal(requests[0][1].credentials, "omit");
  assert.equal(requests[0][1].referrerPolicy, "no-referrer");
});

test("missing, incomplete, unrelated or foreign-host assets keep individual fallbacks", async () => {
  const assets = release.assets.map((asset) => ({ ...asset }));
  assets[1].state = "new";
  assets[2].name = "other-app-linux-x86_64.AppImage";
  assets[3].browser_download_url = "https://example.com/newtopo.zip";
  assets[4].name = "newtopo-1.0.0-linux-amd64.deb";
  assets.pop();
  const result = await render(async () => ({ ok: true, json: async () => ({ ...release, assets }) }));
  assert.equal(result.label.textContent, "Version 9.8.7");
  assert.equal(result.links[0].href, release.assets[0].browser_download_url);
  assert.ok(result.links.slice(1).every((link) => link.href === fallback));
});

test("drafts, prereleases and malformed metadata keep the fallback", async () => {
  for (const data of [
    { ...release, draft: true }, { ...release, prerelease: true },
    { ...release, tag_name: "v9.8.7-rc.1" }, { ...release, tag_name: "unexpected" },
    { ...release, assets: null }, {}, null,
  ]) {
    assertFallback(await render(async () => ({ ok: true, json: async () => data })));
  }
});

test("API rejection, rate limiting and invalid JSON fail quietly", async () => {
  for (const response of [
    async () => { throw new Error("network blocked"); },
    async () => ({ ok: false, status: 403, json: async () => { throw new Error("must not parse"); } }),
    async () => ({ ok: true, json: async () => { throw new SyntaxError("invalid JSON"); } }),
  ]) assertFallback(await render(response));
});
