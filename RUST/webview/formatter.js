window.ConnectFormatter = (() => {
  function escapeHtml(value) {
    return String(value ?? "")
      .replace(/&/g, "&amp;")
      .replace(/</g, "&lt;")
      .replace(/>/g, "&gt;")
      .replace(/"/g, "&quot;")
      .replace(/'/g, "&#039;");
  }

  function highlight(code) {
    let html = escapeHtml(code);
    html = html.replace(/(\/\/[^\n]*|#[^\n]*)/g, '<span style="color:#7f8da3">$1</span>');
    html = html.replace(/(&quot;[^&]*?&quot;|&#039;[^&]*?&#039;)/g, '<span style="color:#d7c56f">$1</span>');
    html = html.replace(/\b(const|let|var|function|return|if|else|for|while|class|import|export|from|async|await|try|catch|throw|new|def|self|with|as|yield)\b/g, '<span style="color:#86b7ff">$1</span>');
    html = html.replace(/\b(true|false|null|undefined|None|True|False|\d+)\b/g, '<span style="color:#f2b84b">$1</span>');
    return html;
  }

  function formatMarkdown(text) {
    let value = String(text ?? "");
    if ((value.match(/```/g) || []).length % 2 !== 0) {
      value += "\n```";
    }

    const blocks = [];
    const inlines = [];
    const stashBlock = (html) => {
      blocks.push(html);
      return `\n@@BLOCK_${blocks.length - 1}@@\n`;
    };
    const stashInline = (html) => {
      inlines.push(html);
      return `@@INLINE_${inlines.length - 1}@@`;
    };

    value = value.replace(/<tool_use\s+[^>]*name="([^"]+)"[^>]*>([\s\S]*?)<\/tool_use>/g, (_, name, body) => {
      return stashBlock(`<div class="tool-card"><div class="tool-title">~ <strong>${escapeHtml(name)}</strong></div><pre class="tool-result">${escapeHtml(body.trim())}</pre></div>`);
    });
    value = value.replace(/<tool_result\s+[^>]*name="([^"]+)"[^>]*>([\s\S]*?)<\/tool_result>/g, (_, name, body) => {
      return stashBlock(`<div class="tool-card"><div class="tool-title">OK <strong>${escapeHtml(name)}</strong></div><pre class="tool-result">${escapeHtml(body.trim())}</pre></div>`);
    });
    value = value.replace(/```([^\n\r`]*)\r?\n([\s\S]*?)```/g, (_, lang, code) => {
      const label = escapeHtml((lang || "code").trim() || "code");
      return stashBlock(`<div class="code-wrap"><span class="code-lang">${label}</span><pre><code>${highlight(code)}</code></pre><button class="copy-code" data-copy-code>Copy</button></div>`);
    });
    value = value.replace(/`([^`\r\n]+)`/g, (_, code) => stashInline(`<code>${escapeHtml(code)}</code>`));

    const html = escapeHtml(value);
    const lines = html.split(/\r?\n/);
    const out = [];
    const renderInline = (s) => s
      .replace(/\*\*([^*\r\n]+)\*\*/g, "<strong>$1</strong>")
      .replace(/(^|[^*])\*([^*\r\n]+)\*(?!\*)/g, "$1<em>$2</em>")
      .replace(/\[([^\]]+)\]\((https?:\/\/[^)]+)\)/g, (_, label, url) => {
        const safe = safeHttpUrl(url);
        return safe ? `<a href="${safe}">${label}</a>` : label;
      });
    const isTableStart = (i) =>
      i + 1 < lines.length
      && lines[i].trim().startsWith("|")
      && /^\s*\|?\s*:?-{3,}/.test(lines[i + 1]);
    const isBlockLine = (i) => {
      if (i < 0 || i >= lines.length) return false;
      const s = lines[i];
      return /^@@BLOCK_\d+@@$/.test(s.trim())
        || /^\s*(#{1,6})\s+(.+)$/.test(s)
        || /^\s*([-*_]){3,}\s*$/.test(s)
        || /^\s*[-*+]\s+/.test(s)
        || /^\s*\d+\.\s+/.test(s)
        || /^\s*&gt;\s?/.test(s)
        || isTableStart(i);
    };

    let idx = 0;
    while (idx < lines.length) {
      const ln = lines[idx];
      const trimmed = ln.trim();
      if (/^@@BLOCK_\d+@@$/.test(trimmed)) {
        out.push(trimmed);
        idx++;
        continue;
      }
      const hm = ln.match(/^\s*(#{1,6})\s+(.+)$/);
      if (hm) {
        const lvl = hm[1].length;
        out.push(`<h${lvl} class="md-h">${renderInline(hm[2])}</h${lvl}>`);
        idx++;
        continue;
      }
      if (/^\s*([-*_]){3,}\s*$/.test(ln)) {
        out.push('<hr class="md-hr">');
        idx++;
        continue;
      }
      if (isTableStart(idx)) {
        const splitRow = (r) => r.trim().replace(/^\|/, "").replace(/\|$/, "").split("|").map((c) => renderInline(c.trim()));
        const headers = splitRow(ln);
        idx += 2;
        let tbl = '<table class="md-table"><thead><tr>' + headers.map((h) => `<th>${h}</th>`).join("") + "</tr></thead><tbody>";
        while (idx < lines.length && lines[idx].trim().startsWith("|")) {
          const cols = splitRow(lines[idx]);
          tbl += "<tr>" + cols.map((c) => `<td>${c}</td>`).join("") + "</tr>";
          idx++;
        }
        tbl += "</tbody></table>";
        out.push(tbl);
        continue;
      }
      if (/^\s*&gt;\s?/.test(ln)) {
        const qLines = [];
        while (idx < lines.length && /^\s*&gt;\s?/.test(lines[idx])) {
          qLines.push(renderInline(lines[idx].replace(/^\s*&gt;\s?/, "")));
          idx++;
        }
        out.push(`<blockquote class="md-quote">${qLines.join("<br>")}</blockquote>`);
        continue;
      }
      if (/^\s*[-*+]\s+/.test(ln)) {
        const items = [];
        while (idx < lines.length && /^\s*[-*+]\s+/.test(lines[idx])) {
          items.push(`<li>${renderInline(lines[idx].replace(/^\s*[-*+]\s+/, ""))}</li>`);
          idx++;
        }
        out.push(`<ul class="md-list">${items.join("")}</ul>`);
        continue;
      }
      if (/^\s*\d+\.\s+/.test(ln)) {
        const items = [];
        while (idx < lines.length && /^\s*\d+\.\s+/.test(lines[idx])) {
          items.push(`<li>${renderInline(lines[idx].replace(/^\s*\d+\.\s+/, ""))}</li>`);
          idx++;
        }
        out.push(`<ol class="md-list">${items.join("")}</ol>`);
        continue;
      }
      if (trimmed === "") {
        const prevIsBlock = idx > 0 && isBlockLine(idx - 1);
        const nextIsBlock = isBlockLine(idx + 1);
        if (!prevIsBlock && !nextIsBlock && out.length > 0 && out[out.length - 1] !== "<br>") {
          out.push("<br>");
        }
        idx++;
        continue;
      }
      out.push(renderInline(ln));
      if (idx + 1 < lines.length && !isBlockLine(idx + 1) && lines[idx + 1].trim() !== "") {
        out.push("<br>");
      }
      idx++;
    }
    let result = out.join("");
    result = result.replace(/@@BLOCK_(\d+)@@/g, (_, index) => blocks[Number(index)] ?? "");
    result = result.replace(/@@INLINE_(\d+)@@/g, (_, index) => inlines[Number(index)] ?? "");
    return result;
  }

  function safeHttpUrl(value) {
    try {
      const decoded = value.replace(/&amp;/g, "&");
      const url = new URL(decoded);
      if (url.protocol !== "http:" && url.protocol !== "https:") {
        return "";
      }
      return escapeHtml(url.toString());
    } catch {
      return "";
    }
  }

  return { escapeHtml, formatMarkdown };
})();
