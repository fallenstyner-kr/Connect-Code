window.ConnectFormatter = (() => {
  function escapeHtml(value) {
    const div = document.createElement("div");
    div.innerText = value ?? "";
    return div.innerHTML;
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
    let value = text ?? "";
    if ((value.match(/```/g) || []).length % 2 !== 0) {
      value += "\n```";
    }

    const blocks = [];
    const stash = (html) => {
      blocks.push(html);
      return `@@BLOCK_${blocks.length - 1}@@`;
    };

    value = value.replace(/<tool_use\s+[^>]*name="([^"]+)"[^>]*>([\s\S]*?)<\/tool_use>/g, (_, name, body) => {
      return stash(`<div class="tool-card"><div class="tool-title">~ <strong>${escapeHtml(name)}</strong></div><pre class="tool-result">${escapeHtml(body.trim())}</pre></div>`);
    });
    value = value.replace(/<tool_result\s+[^>]*name="([^"]+)"[^>]*>([\s\S]*?)<\/tool_result>/g, (_, name, body) => {
      return stash(`<div class="tool-card"><div class="tool-title">OK <strong>${escapeHtml(name)}</strong></div><pre class="tool-result">${escapeHtml(body.trim())}</pre></div>`);
    });
    value = value.replace(/```(\w*)\n([\s\S]*?)```/g, (_, lang, code) => {
      const label = escapeHtml(lang || "code");
      return stash(`<div class="code-wrap"><span class="code-lang">${label}</span><pre><code>${highlight(code)}</code></pre><button class="copy-code" data-copy-code>Copy</button></div>`);
    });
    value = value.replace(/`([^`]+)`/g, (_, code) => stash(`<code>${escapeHtml(code)}</code>`));

    let html = escapeHtml(value);
    html = html
      .replace(/\*\*([^*]+)\*\*/g, "<strong>$1</strong>")
      .replace(/\[([^\]]+)\]\((https?:\/\/[^)]+)\)/g, (_, label, url) => {
        const safe = safeHttpUrl(url);
        return safe ? `<a href="${safe}">${label}</a>` : label;
      })
      .replace(/\n/g, "<br>");
    html = html.replace(/@@BLOCK_(\d+)@@/g, (_, index) => blocks[Number(index)] ?? "");
    return html;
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
