export function openAiCompatUrl(baseUrl: string, path: string): string {
  const base = baseUrl.replace(/\/+$/, "");
  const normalizedPath = path.replace(/^\/+/, "");
  if (/\/(?:openai\/)?v\d+\w*$/i.test(base)) return `${base}/${normalizedPath}`;
  return `${base}/v1/${normalizedPath}`;
}

export function anthropicUrl(baseUrl: string, path: string): string {
  const base = (baseUrl || "https://api.anthropic.com").replace(/\/+$/, "");
  const normalizedPath = path.replace(/^\/+/, "");
  if (base.endsWith("/v1")) return `${base}/${normalizedPath}`;
  return `${base}/v1/${normalizedPath}`;
}
