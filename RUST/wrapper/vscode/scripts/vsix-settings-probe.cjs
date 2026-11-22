/**
 * Verify installed VSIX settings inside an isolated VS Code Extension Host.
 * Log contract: writes only version and numeric verification results to the test report;
 * report failures fail the probe, never an application run. No user settings are read.
 */
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vscode = require("vscode");

exports.run = async function () {
  const reportPath = path.resolve(__dirname, `../LOG/vsix-settings-${require("../package.json").version}.json`);
  try {
    const extension = vscode.extensions.getExtension("sh-82-lee.connect-code");
    assert.ok(extension, "installed extension must be available");
    await extension.activate();
    assert.equal(extension.packageJSON.version, require("../package.json").version);
    const sections = [extension.packageJSON.contributes.configuration].flat();
    const properties = Object.assign({}, ...sections.map(section => section.properties));
    const { Settings } = require(path.join(extension.extensionPath, "out/src/config/Settings.js"));
    const bounds = {
      "plan.phaseMaxIterations": 999,
      // 2026-10-21 최대 상한 한도: 100 → 999, 50 → 99.
      "goal.maxConsecutiveFailures": 999,
      "plan.maxConsecutivePhasePauses": 99,
      "runtime.maxIterations": 999,
    };
    for (const [key, max] of Object.entries(bounds)) {
      assert.equal(properties[`connectCode.${key}`].maximum, max, `${key} manifest maximum`);
    }
    const results = [];
    for (const target of [vscode.ConfigurationTarget.Global, vscode.ConfigurationTarget.Workspace]) {
      for (const [key, max] of Object.entries(bounds)) {
        await vscode.workspace.getConfiguration("connectCode").update(key, max, target);
        const fresh = vscode.workspace.getConfiguration("connectCode");
        const stored = fresh.inspect(key);
        assert.equal(target === vscode.ConfigurationTarget.Global ? stored.globalValue : stored.workspaceValue, max);
        assert.equal(fresh.get(key), max, `${key} effective configuration`);
        const settings = Settings.load(fresh);
        const [section, field] = key.split(".");
        assert.equal(settings[section][field], max, `${key} runtime loader`);
        results.push({ key, target: target === vscode.ConfigurationTarget.Global ? "user" : "workspace", value: max });
      }
    }
    fs.writeFileSync(reportPath, JSON.stringify({ ok: true, version: extension.packageJSON.version, results }, null, 2));
  } catch (error) {
    fs.writeFileSync(reportPath, JSON.stringify({ ok: false, error: String(error) }));
    throw error;
  }
};
