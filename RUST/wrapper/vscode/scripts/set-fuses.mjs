/**
 * set-fuses.mjs — Apply Electron Fuses to the packaged electron binary.
 *
 * Per GUI_Plan requirements:
 * - 03 ADR-016 / 20 §18: RunAsNode: false, EnableCookieEncryption: true,
 *   EnableNodeOptionsEnvironmentVariable: false, EnableNodeCliInspectArguments: false
 * - 12 §4: utilityProcess must not allow arbitrary Node script execution via ELECTRON_RUN_AS_NODE
 * - 17 R-205 / 22 §168: active content 실행 금지 + fuse 기반 보안 강화
 *
 * This script MUST be run AFTER electron-forge package but BEFORE signing,
 * against the actual packaged electron.exe binary.
 *
 * Usage: node scripts/set-fuses.mjs [path-to-electron.exe]
 * If no path provided, it looks in the standard forge-out directory.
 */
import { flipFuses, FuseVersion, FuseV1Options } from "@electron/fuses";
import { existsSync, statSync } from "node:fs";
import { join } from "node:path";

/**
 * Find the electron.exe binary to apply fuses to.
 * Searches standard forge-out locations first, then uses the provided path.
 */
function findElectronBinary(customPath) {
  if (customPath && existsSync(customPath)) {
    return customPath;
  }

  // Standard forge-out location for Squirrel installer
  const forgeOutPaths = [
    "forge-out/CONNECT Code-win32-x64",      // x64 Squirrel output
    "forge-out/connect-code-desktop-win32-x64",
    "desktop/forge-out/CONNECT Code-win32-x64",
    "desktop/forge-out/connect-code-desktop-win32-x64",
  ];

  for (const base of forgeOutPaths) {
    const electronExe = join(base, "electron.exe");
    if (existsSync(electronExe)) {
      return electronExe;
    }
  }

  // Fallback: look in node_modules/electron/dist
  const nodeModulesPath = join(process.cwd(), "node_modules/electron/dist/electron.exe");
  if (existsSync(nodeModulesPath)) {
    console.warn(
      "⚠️ No forge-out found. Applying fuses to development electron.exe (node_modules).\n" +
      "   In production, this script should run against the packaged binary after electron-forge package."
    );
    return nodeModulesPath;
  }

  throw new Error(
    "Cannot find electron.exe. Provide a path or run after electron-forge package.\n" +
    "Searched:\n" +
    forgeOutPaths.map((p) => `  ${join(process.cwd(), p)}`).join("\n")
  );
}

async function main() {
  const targetPath = process.argv[2] || undefined;
  const electronPath = findElectronBinary(targetPath);

  console.log(`Applying Electron Fuses to: ${electronPath}`);

  try {
    await flipFuses(electronPath, {
      version: FuseVersion.V1,
      [FuseV1Options.RunAsNode]: false,           // Prevent ELECTRON_RUN_AS_NODE script execution
      [FuseV1Options.EnableCookieEncryption]: true, // Encrypt cookies
      [FuseV1Options.EnableNodeOptionsEnvironmentVariable]: false, // Block --inspect etc.
      [FuseV1Options.EnableNodeCliInspectArguments]: false,        // Block CLI inspect args
      [FuseV1Options.EnableEmbeddedAsarIntegrityValidation]: true,  // Validate ASAR integrity
      [FuseV1Options.OnlyLoadAppFromAsar]: true,                    // Only load from ASAR
    });

    console.log("✅ Electron Fuses applied successfully.");
    console.log("   - RunAsNode: OFF");
    console.log("   - Cookie encryption: ON");
    console.log("   - Node options env var: BLOCKED");
    console.log("   - CLI inspect args: BLOCKED");
    console.log("   - ASAR integrity validation: ENABLED");
    console.log("   - Only load from ASAR: TRUE");
  } catch (err) {
    console.error("❌ Failed to apply Electron Fuses:", err.message);
    process.exit(1);
  }
}

main();
