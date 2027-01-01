import { chmod, copyFile, mkdir, readFile, writeFile } from "node:fs/promises";
import { join } from "node:path";

const [bundle, binary, deploymentTarget] = process.argv.slice(2);
if (!bundle || !binary || !deploymentTarget) {
  throw new Error("Usage: bundle.ts <hexu.app path> <Mach-O binary> <deployment target>");
}

const source = new URL("../", import.meta.url);
const contents = join(bundle, "Contents");
const resources = join(contents, "Resources");
const exe = join(contents, "MacOS", "hexu-ui");
await mkdir(resources, { recursive: true });
await mkdir(join(contents, "MacOS"), { recursive: true });
await copyFile(binary, exe);
await chmod(exe, 0o755);
await copyFile(new URL("deps/ghostty/LICENSE", source), join(resources, "libghostty-vt-LICENSE"));

const cargo = await readFile(new URL("Cargo.toml", source), "utf8");
const version = cargo.match(/^version = "([0-9.]+)"$/m)?.[1];
if (!version) throw new Error("Could not read the hexu release version");
const plist = await readFile(new URL("macos/Info.plist", source), "utf8");
await writeFile(
  join(contents, "Info.plist"),
  plist
    .replace(/(<key>CFBundleShortVersionString<\/key><string>)[^<]*/, `$1${version}`)
    .replace(/(<key>CFBundleVersion<\/key><string>)[^<]*/, `$1${version}`)
    .replace("</dict>\n</plist>", `    <key>LSMinimumSystemVersion</key><string>${deploymentTarget}</string>\n</dict>\n</plist>`),
);

const icons = [
  ["icp4", 16],
  ["icp5", 32],
  ["icp6", 64],
  ["ic07", 128],
  ["ic08", 256],
  ["ic09", 512],
  ["ic10", 1024],
  ["ic11", 32],
  ["ic12", 64],
  ["ic13", 256],
  ["ic14", 512],
] as const;
const chunks = await Promise.all(icons.map(async ([type, pixels]) => {
  const png = await readFile(new URL(`assets/icons/${pixels}x${pixels}/hexu.png`, source));
  const header = Buffer.alloc(8);
  header.write(type, 0, "ascii");
  header.writeUInt32BE(header.length + png.length, 4);
  return Buffer.concat([header, png]);
}));
const header = Buffer.alloc(8);
header.write("icns", 0, "ascii");
header.writeUInt32BE(chunks.reduce((size, chunk) => size + chunk.length, header.length), 4);
await writeFile(join(resources, "hexu.icns"), Buffer.concat([header, ...chunks]));
