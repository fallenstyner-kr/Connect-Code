window.ConnectFormatter = (() => {
  function escapeHtml(value) {
    return String(value ?? "")
      .replace(/&/g, "&amp;")
      .replace(/</g, "&lt;")
      .replace(/>/g, "&gt;")
      .replace(/"/g, "&quot;")
      .replace(/'/g, "&#039;");
  }

  // 한 번에 훑는다 — 먼저 이스케이프한 HTML 위에 정규식을 여러 번 덧씌우면 `'` 가 만든 `&#039;` 의 `#039;…` 를 주석으로,
  // `039` 를 숫자로 다시 잘라 작은따옴표가 `&#039;` 글자로 깨져 보이고 복사도 깨졌다(Y-05). 원문에서 토큰을 찾고 토큰마다 이스케이프한다.
  const HIGHLIGHT_TOKEN = new RegExp(
    [
      "(\"(?:\\\\[\\s\\S]|[^\"\\\\\\n])*\"|'(?:\\\\[\\s\\S]|[^'\\\\\\n])*')", // 1: 문자열
      "(\\/\\/[^\\n]*|#[^\\n]*)", // 2: 주석
      "\\b(const|let|var|function|return|if|else|for|while|class|import|export|from|async|await|try|catch|throw|new|def|self|with|as|yield)\\b", // 3: 키워드
      "\\b(true|false|null|undefined|None|True|False|\\d+)\\b", // 4: 상수 · 숫자
    ].join("|"),
    "g"
  );
  const HIGHLIGHT_COLORS = [null, "#d7c56f", "#7f8da3", "#86b7ff", "#f2b84b"];

  function highlight(code) {
    const src = String(code ?? "");
    let out = "";
    let last = 0;
    HIGHLIGHT_TOKEN.lastIndex = 0;
    for (let m = HIGHLIGHT_TOKEN.exec(src); m; m = HIGHLIGHT_TOKEN.exec(src)) {
      if (m[0] === "") { HIGHLIGHT_TOKEN.lastIndex += 1; continue; }
      let kind = 1;
      while (kind < 4 && m[kind] === undefined) kind += 1;
      out += escapeHtml(src.slice(last, m.index));
      out += `<span style="color:${HIGHLIGHT_COLORS[kind]}">${escapeHtml(m[0])}</span>`;
      last = m.index + m[0].length;
    }
    return out + escapeHtml(src.slice(last));
  }

  function formatMarkdown(text) {
    let value = String(text ?? "");
    if ((value.match(/```/g) || []).length % 2 !== 0) {
      value += "\n```";
    }

    const blocks = [];
    const inlines = [];
    // SEC-M04: 호출마다 무작위 센티넬 토큰을 사용해 사용자/모델 입력 속 리터럴 문자열이
    // 치환 플레이스홀더와 충돌하거나 `<a href="...">` 속성을 탈출하지 못하게 한다.
    const sentinel = `CC${Math.random().toString(36).slice(2, 10)}${Date.now().toString(36)}`;
    const blockRe = new RegExp(`^@@${sentinel}_BLOCK_(\\d+)@@$`);
    const blockGlobalRe = new RegExp(`@@${sentinel}_BLOCK_(\\d+)@@`, "g");
    const inlineGlobalRe = new RegExp(`@@${sentinel}_INLINE_(\\d+)@@`, "g");
    const stashBlock = (html) => {
      blocks.push(html);
      return `\n@@${sentinel}_BLOCK_${blocks.length - 1}@@\n`;
    };
    const stashInline = (html) => {
      inlines.push(html);
      return `@@${sentinel}_INLINE_${inlines.length - 1}@@`;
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
    // `_기울임_` 은 낱말 앞뒤에서만 — `snake_case` · `__init__` · 주소 속의 밑줄은 글자다.
    const emphasize = (s) => s
      .replace(/\*\*([^*\r\n]+)\*\*/g, "<strong>$1</strong>")
      .replace(/(^|[^*])\*([^*\r\n]+)\*(?!\*)/g, "$1<em>$2</em>")
      .replace(/~~(?=[^\s~])([^~\r\n]*[^\s~])~~/g, "<del>$1</del>")
      .replace(/(^|[\s([{;,.:!?])_(?![\s_])([^_\r\n]*[^\s_])_(?![\p{L}\p{N}_/\\])/gu, "$1<em>$2</em>");
    const renderInline = (s) => {
      // 링크는 먼저 떼어 둔다 — 주소 속의 `*` · `_` · `~` 가 강조로 바뀌면 주소가 달라진다.
      const links = [];
      const held = s.replace(/(!?)\[([^\]]*)\]\((https?:\/\/[^)]+)\)/g, (all, bang, label, url) => {
        if (!bang && !label) return all;
        const safe = safeHttpUrl(url);
        // 그림은 내려받지 않고 링크로 보인다 — 답을 읽는 것만으로 바깥에 요청이 나가면 안 된다.
        const text = bang ? `🖼 ${label || url}` : emphasize(label);
        links.push(safe ? `<a href="${safe}">${text}</a>` : text);
        return `\u0001${links.length - 1}\u0001`;
      });
      return emphasize(held).replace(/\u0001(\d+)\u0001/g, (_, i) => links[Number(i)] ?? "");
    };
    const listItem = /^(\s*)([-*+]|\d+\.)\s+(.*)$/;
    // 들여쓴 항목은 바로 위 항목 안의 목록이 된다.
    const renderList = (items) => {
      let html = "";
      const open = [];
      const close = () => { html += `</li></${open.pop().tag}>`; };
      for (const item of items) {
        const tag = item.ordered ? "ol" : "ul";
        while (open.length && item.indent < open[open.length - 1].indent) close();
        let top = open[open.length - 1];
        if (top && item.indent === top.indent && top.tag !== tag) {
          close();
          top = null;
        }
        if (!top || item.indent > top.indent) {
          html += `<${tag} class="md-list">`;
          open.push({ indent: item.indent, tag });
        } else {
          html += "</li>";
        }
        html += `<li>${renderInline(item.text)}`;
      }
      while (open.length) close();
      return html;
    };
    const isTableStart = (i) =>
      i + 1 < lines.length
      && lines[i].trim().startsWith("|")
      && /^\s*\|?\s*:?-{3,}/.test(lines[i + 1]);
    const isBlockLine = (i) => {
      if (i < 0 || i >= lines.length) return false;
      const s = lines[i];
      return blockRe.test(s.trim())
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
      if (blockRe.test(trimmed)) {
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
      if (listItem.test(ln)) {
        const items = [];
        while (idx < lines.length) {
          const found = lines[idx].match(listItem);
          if (!found) break;
          items.push({ indent: found[1].replace(/\t/g, "    ").length, ordered: /\d/.test(found[2]), text: found[3] });
          idx++;
        }
        out.push(renderList(items));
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
    result = result.replace(blockGlobalRe, (_, index) => blocks[Number(index)] ?? "");
    result = result.replace(inlineGlobalRe, (_, index) => inlines[Number(index)] ?? "");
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
