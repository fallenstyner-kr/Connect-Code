import { findPluginManifest, parsePluginManifestFile, type PluginManifest } from "./ManifestParser.js";

export interface PluginLoadResult {
  loaded: PluginManifest[];
  diagnostics: string[];
}

export class PluginLoader {
  async load(paths: string[]): Promise<PluginLoadResult> {
    const loaded: PluginManifest[] = [];
    const diagnostics: string[] = [];
    const toolNames = new Set<string>();
    for (const pluginPath of paths) {
      try {
        const manifestPath = await findPluginManifest(pluginPath);
        const manifest = await parsePluginManifestFile(manifestPath);
        for (const tool of manifest.tools ?? []) {
          if (toolNames.has(tool.name)) throw new Error(`Tool collision: ${tool.name}`);
          toolNames.add(tool.name);
        }
        loaded.push(manifest);
      } catch (error) {
        diagnostics.push(`${pluginPath}: ${error instanceof Error ? error.message : String(error)}`);
      }
    }
    return { loaded, diagnostics };
  }
}
