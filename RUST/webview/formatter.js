window.ConnectFormatter = (() => {
  // 화면 언어를 아는 쪽(main.js)이 바꿔 넣는 글자 (49차 BUG-085).
  const labels = { copy: "Copy" };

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

  /*
   * `*` · `_` 강조 — CommonMark 의 좌우 붙임(flanking) 규칙으로 짝을 짓는다. 짝이 없는 기호는 글자로 남는다(49차 BUG-062:
   * `2 * 3 * 4` · `*.ts 와 *.js` 의 `*` 가 사라졌다). 답에서 흔한 글은 규칙보다 글자를 지킨다:
   *   - 영문 · 숫자 사이의 `*` 하나(`a*b*c`), 숫자 사이의 `**`(`2**3**4`), 경로 무늬(`src/**\/*.ts`)는 강조가 아니다.
   *   - 한글 · 한자 옆에서는 문장 부호가 있어도 붙인 것으로 본다(`**'설정'**을`).
   *   - `_` 는 낱말의 경계에서만 연다 · 닫는다(`$_` · `{_` · `(_.x` · `__init__` 은 글자).
   *   - `\` 는 글자다. 바로 뒤의 `*` · `_` · 백틱이 정말 강조 · 코드가 될 자리에서만 그것을 막고 사라진다(Windows 경로 · 정규식).
   * 받는 글은 이미 HTML 이스케이프한 것이라 여기서 더하는 것은 정해진 태그뿐이다. 글 길이에 비례하는 시간만 쓴다.
   */
  const PUNCT = /[\p{P}\p{S}\u0000-\u001f]/u;
  const CJK = /[\u1100-\u11ff\u3040-\u30ff\u3130-\u318f\u3400-\u9fff\uac00-\ud7af]/;
  const ALNUM = /[A-Za-z0-9]/;
  const DIGIT = /[0-9]/;
  const SLASH = /[/\\]/;
  const UNDER_OPEN_AFTER = /[\s([{;,.:!?]/; // `_` 를 열 수 있는 앞 글자
  const UNDER_OPEN_NOT_BEFORE = /[\s_.,:;!?)\]}=+\-/\\|]/; // 여는 `_` 뒤에 올 수 없는 글자
  const UNDER_CLOSE_NOT_AFTER = /[\s_([{=+\-/\\|$]/; // 닫는 `_` 앞에 올 수 없는 글자
  const WORD = /[\p{L}\p{N}_/\\]/u;

  function delimiterRun(src, start, length) {
    const ch = src[start];
    const prev = start ? src[start - 1] : " ";
    const after = start + length;
    const next = src[after] ?? " ";
    let open = false;
    let close = false;
    if (ch === "_") {
      if (length === 1) {
        open = (start === 0 || UNDER_OPEN_AFTER.test(prev)) && !UNDER_OPEN_NOT_BEFORE.test(next);
        close = !UNDER_CLOSE_NOT_AFTER.test(prev) && !WORD.test(next);
      }
    } else {
      const prevSpace = /\s/.test(prev);
      const nextSpace = /\s/.test(next);
      const prevPunct = PUNCT.test(prev);
      const nextPunct = PUNCT.test(next);
      open = !nextSpace && (!nextPunct || prevSpace || prevPunct || CJK.test(prev));
      // `**` 는 열린 것만 닫으므로 앞 글자만 본다 — `**C#**language` · `**Note:**text`.
      close = !prevSpace && (length > 1 || !prevPunct || nextSpace || nextPunct || CJK.test(next));
      const inWord = ALNUM.test(prev) && ALNUM.test(next) && (length === 1 || (DIGIT.test(prev) && DIGIT.test(next)));
      // 홀로 선 `.*`(`.\*` · `ls .*`)는 파일 무늬다.
      const dotGlob = length === 1 && prev === "." && (start < 2 || /[\s/\\]/.test(src[start - 2]));
      if (inWord || dotGlob || (SLASH.test(prev) && (SLASH.test(next) || next === "."))) {
        open = false;
        close = false;
      } else if (next === "." && ALNUM.test(src[after + 1] ?? "")) {
        close = false;
      }
    }
    return { start, ch, length, left: length, open, close, opening: "", closing: "" };
  }

  // `literal` 은 `\` 로 막은 글자의 자리 — 기호가 아니므로 거기서 묶음이 갈린다.
  function delimiterRuns(src, literal) {
    const runs = [];
    for (const m of src.matchAll(/\*+|_+/g)) {
      let from = m.index;
      for (let at = m.index; at <= m.index + m[0].length; at++) {
        if (at < m.index + m[0].length && !literal.has(at)) continue;
        if (at > from) runs.push(delimiterRun(src, from, at - from));
        from = at + 1;
      }
    }
    return runs;
  }

  // CommonMark 의 3 의 배수 규칙. `*` 하나와 둘은 짝이 아니다 — `**skill_mcp_* 3종**` 의 `*` 는 글자다.
  const pairable = (opener, closer) =>
    opener.length + closer.length !== 3
    && (!(opener.close || closer.open) || (opener.length + closer.length) % 3 !== 0 || (opener.length % 3 === 0 && closer.length % 3 === 0));

  // 열려 있는 것을 쌓아 두고 짝을 짓는다. 짝을 못 찾은 깊이(`bottom`)는 다시 훑지 않는다 — 기호가 많아도 한 번씩만 본다.
  function pairRuns(runs) {
    const stack = [];
    const bottom = {};
    let under = null; // `_` 는 바로 앞의 `_` 하고만 짝이 된다 — 사이에 `_` 가 있으면 이름이다.
    for (const run of runs) {
      const key = `${run.length % 3}${run.open}`;
      while (run.close && run.left > 0) {
        let at = -1;
        if (run.ch === "_") {
          if (under && stack[under.depth] === under) at = under.depth;
        } else {
          for (let i = stack.length - 1; i >= (bottom[key] || 0); i--) {
            if (stack[i].ch === "*" && pairable(stack[i], run)) { at = i; break; }
          }
        }
        if (at < 0) {
          if (run.ch === "*") bottom[key] = stack.length;
          break;
        }
        const opener = stack[at];
        const use = opener.left >= 2 && run.left >= 2 ? 2 : 1;
        const tag = use === 2 ? "strong" : "em";
        opener.left -= use;
        run.left -= use;
        opener.opening = `<${tag}>${opener.opening}`;
        run.closing += `</${tag}>`;
        // 사이에 남은 기호는 버린다 — 태그가 어긋나게 겹치지 않는다.
        stack.length = opener.left > 0 ? at + 1 : at;
        for (const k in bottom) if (bottom[k] > stack.length) bottom[k] = stack.length;
      }
      const opens = run.open && run.left > 0;
      if (run.ch === "_") under = opens ? run : null;
      if (opens) {
        run.depth = stack.length;
        stack.push(run);
      }
    }
  }

  // `\*` · `\_` 가 있으면 `\` 가 없다고 치고 먼저 짝지어 본다. 거기서 쓰인 기호의 `\` 만 없앤다.
  function unescapeDelimiters(src) {
    const marks = []; // 막는 `\` 의 자리
    for (const m of src.matchAll(/\\+/g)) {
      const after = src[m.index + m[0].length];
      const at = m.index + m[0].length - 1;
      // `**C:\tmp\**` 의 끝 `\` 는 폴더 이름의 것이다 — `**` 앞에서는 낱말의 시작일 때만 막는다.
      const guards = src[at + 2] !== after || /^[\s*_]?$/.test(src[at - 1] ?? "");
      if (m[0].length % 2 && (after === "*" || after === "_") && guards) marks.push(at);
    }
    if (!marks.length) return { text: src, literal: new Set() };
    const without = (dropped) => {
      let text = "";
      let last = 0;
      for (const at of dropped) {
        text += src.slice(last, at);
        last = at + 1;
      }
      return text + src.slice(last);
    };
    const bare = without(marks);
    const runs = delimiterRuns(bare, new Set());
    pairRuns(runs);
    const dropped = [];
    let r = 0;
    marks.forEach((at, i) => {
      const pos = at - i; // `bare` 안에서 그 기호의 자리
      while (runs[r].start + runs[r].length <= pos) r++;
      if (runs[r].opening || runs[r].closing) dropped.push(at);
    });
    const literal = new Set();
    let gone = 0;
    for (const at of marks) {
      if (dropped[gone] === at) literal.add(at - gone++);
      else literal.add(at + 1 - gone);
    }
    return { text: without(dropped), literal };
  }

  function emphasizeRuns(source) {
    const { text, literal } = unescapeDelimiters(source);
    const runs = delimiterRuns(text, literal);
    pairRuns(runs);
    let out = "";
    let last = 0;
    for (const run of runs) {
      out += text.slice(last, run.start) + run.closing + run.ch.repeat(run.left) + run.opening;
      last = run.start + run.length;
    }
    return out + text.slice(last);
  }

  /*
   * 한 줄 코드(`` `…` ``)를 떼어 둔다. 코드 안의 `\` 는 글자다. 코드 밖의 `\`…\`` 처럼 두 백틱을 다 막았을 때만
   * `\` 를 없애고 백틱을 글자로 둔다 — 그 밖에는 `\` 가 그대로 보인다.
   */
  function stashCode(value, stash) {
    const token = /(?<!\\)(\\+)`|`([^`\r\n]+)`/g;
    const stop = /[`\r\n]/g;
    let out = "";
    let last = 0;
    let partner = -1;
    for (let m = token.exec(value); m; m = token.exec(value)) {
      out += value.slice(last, m.index);
      if (m[2] !== undefined) {
        out += stash(`<code>${escapeHtml(m[2])}</code>`);
        last = token.lastIndex;
        continue;
      }
      const tick = m.index + m[1].length;
      stop.lastIndex = tick + 1;
      const next = m[1].length % 2 ? stop.exec(value) : null;
      // 짝 백틱도 `\\` 로 막았을 때만 글자로 본다(`` \`x\` ``). 하나뿐이면 경로의 `\\` 뒤에서 코드가 열리는 것이다.
      let slashes = 0;
      if (next !== null && next[0] === "`") while (value[next.index - 1 - slashes] === "\\") slashes++;
      const opens = slashes % 2 === 1 && next.index > tick + 1;
      if (!opens && !(m[1].length % 2 && tick === partner)) {
        out += m[1];
        last = token.lastIndex = tick; // 이 백틱은 막히지 않았다
        continue;
      }
      if (opens) partner = next.index;
      out += m[1].slice(0, -1) + stash("`");
      last = token.lastIndex;
    }
    return out + value.slice(last);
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
      return stashBlock(`<div class="code-wrap"><span class="code-lang">${label}</span><pre><code>${highlight(code)}</code></pre><button class="copy-code" data-copy-code>${escapeHtml(labels.copy)}</button></div>`);
    });
    value = stashCode(value, stashInline);

    const html = escapeHtml(value);
    const lines = html.split(/\r?\n/);
    const out = [];
    const emphasize = (s) => emphasizeRuns(s).replace(/~~(?=[^\s~])([^~\r\n]*[^\s~])~~/g, "<del>$1</del>");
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

  return { escapeHtml, formatMarkdown, labels };
})();
