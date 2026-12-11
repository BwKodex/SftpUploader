// Prints an HTML fragment with the licences of the npm packages the desktop
// app ships (production dependencies of gui/, after `npm ci`). Used by
// scripts/third-party-licenses.sh. Usage: node scripts/npm-licenses.mjs
import { execFileSync } from "node:child_process";
import { readdirSync, readFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const gui = join(dirname(fileURLToPath(import.meta.url)), "..", "gui");
const tree = JSON.parse(
  execFileSync("npm", ["ls", "--omit=dev", "--all", "--long", "--json"], {
    cwd: gui,
    encoding: "utf8",
    shell: process.platform === "win32",
    maxBuffer: 64 * 1024 * 1024,
  }),
);

const packages = new Map();
const walk = (deps) => {
  for (const [name, dep] of Object.entries(deps ?? {})) {
    const key = `${name}@${dep.version}`;
    if (!dep.path || packages.has(key)) continue;
    packages.set(key, { name, version: dep.version, path: dep.path });
    walk(dep.dependencies);
  }
};
walk(tree.dependencies);

const escape = (s) =>
  s.replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;");

const licenceText = (path) => {
  const file = readdirSync(path).find((f) => /^(licen[cs]e|copying)/i.test(f));
  return file ? readFileSync(join(path, file), "utf8") : null;
};

const out = ["<h2>npm packages (desktop app)</h2>"];
for (const pkg of [...packages.values()].sort((a, b) =>
  a.name.localeCompare(b.name),
)) {
  const manifest = JSON.parse(readFileSync(join(pkg.path, "package.json"), "utf8"));
  const licence =
    typeof manifest.license === "string" ? manifest.license : "see text";
  const text = licenceText(pkg.path);
  if (!text) {
    console.error(`no licence file in ${pkg.name}@${pkg.version}`);
    process.exitCode = 1;
  }
  out.push(`<h3>${escape(pkg.name)} ${escape(pkg.version)} (${escape(licence)})</h3>`);
  out.push(`<pre>${escape(text ?? "")}</pre>`);
}
console.log(out.join("\n"));
