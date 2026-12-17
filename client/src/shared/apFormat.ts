export type ApTextToken =
  | { kind: 'text'; text: string }
  | { kind: 'ap'; text: string; raw: string };

/** AP数値を表示用テキストへ整形する（1000以上は小数第1位切り捨ての K 表記。例: 1623 -> "1.6K"） */
export function formatAp(value: number): string {
  if (!Number.isFinite(value)) return '0';
  const sign = value < 0 ? '-' : '';
  const abs = Math.trunc(Math.abs(value));
  if (abs < 1000) {
    return `${sign}${abs}`;
  }
  const tenths = Math.floor(abs / 100);
  const whole = Math.floor(tenths / 10);
  const frac = tenths % 10;
  return frac === 0 ? `${sign}${whole}K` : `${sign}${whole}.${frac}K`;
}

function pushTextToken(tokens: ApTextToken[], text: string): void {
  if (!text) return;
  const last = tokens[tokens.length - 1];
  if (last && last.kind === 'text') {
    last.text += text;
  } else {
    tokens.push({ kind: 'text', text });
  }
}

/** テキスト内の AP 数値表現を抽出し、1000以上の値のみ K 表記トークンへ変換する */
export function tokenizeApText(text: string): ApTextToken[] {
  if (!text) return [];
  // 1) 範囲表記: "500〜1500 AP"
  // 2) 単一表記: "-1623 AP", "+1500 AP", "9999 AP"
  // 3) 管理者AP変更ログ向け: "AP が +1500", "AP を 1500"（後続に AP 接尾辞や数字が続く場合は部分一致させない）
  const re = /(\d+)〜(\d+)(\s*AP\b)|([+-]?)(\d+)(\s*AP\b)|(AP\s*(?:が|を)\s*)([+-]?)(\d+)(?!\d|\s*AP\b)/g;
  const tokens: ApTextToken[] = [];
  let lastIndex = 0;
  let match: RegExpExecArray | null;

  while ((match = re.exec(text)) !== null) {
    if (match.index > lastIndex) {
      pushTextToken(tokens, text.slice(lastIndex, match.index));
    }
    const raw = match[0];

    if (match[1] !== undefined && match[2] !== undefined && match[3] !== undefined) {
      const start = Number(match[1]);
      const end = Number(match[2]);
      const suffix = match[3];
      if (start >= 1000 || end >= 1000) {
        tokens.push({
          kind: 'ap',
          text: `${formatAp(start)}〜${formatAp(end)}${suffix}`,
          raw,
        });
      } else {
        pushTextToken(tokens, raw);
      }
    } else if (match[5] !== undefined && match[6] !== undefined) {
      const sign = match[4] ?? '';
      const num = Number(match[5]);
      const suffix = match[6];
      if (num >= 1000) {
        tokens.push({
          kind: 'ap',
          text: `${sign}${formatAp(num)}${suffix}`,
          raw,
        });
      } else {
        pushTextToken(tokens, raw);
      }
    } else if (match[7] !== undefined && match[9] !== undefined) {
      const prefix = match[7];
      const sign = match[8] ?? '';
      const numStr = match[9];
      const num = Number(numStr);
      if (num >= 1000) {
        pushTextToken(tokens, prefix);
        tokens.push({
          kind: 'ap',
          text: `${sign}${formatAp(num)}`,
          raw: `${sign}${numStr}`,
        });
      } else {
        pushTextToken(tokens, raw);
      }
    } else {
      pushTextToken(tokens, raw);
    }

    lastIndex = match.index + raw.length;
  }

  if (lastIndex < text.length) {
    pushTextToken(tokens, text.slice(lastIndex));
  }
  return tokens;
}

/** テキスト中の 1000 以上の AP 数値表現を K 単位へ変換する */
export function formatApInText(text: string): string {
  if (!text) return text;
  const tokens = tokenizeApText(text);
  let hasAp = false;
  for (const tok of tokens) {
    if (tok.kind === 'ap') {
      hasAp = true;
      break;
    }
  }
  return hasAp ? tokens.map((t) => t.text).join('') : text;
}
