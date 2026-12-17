// Writes every GraphQL document a T3 Code build defines, one file per operation, as T3 Code
// sends it.
//
// Usage: node scripts/capture/t3code-documents.mjs <server bundle .mjs> <output dir> [prefixes]
//
// T3 Code's server is one bundle in the app's `app.asar`, under `apps/server/dist/`: extract the
// archive with `npx @electron/asar extract` and pass the `.mjs` file that defines
// `PullRequestCore`. A build that ships as a single `t3` executable (`t3 serve`) carries the same
// bundle minified inside it: pass the executable. Operations built with effect/graphql keep their
// document as a template; this joins it the way effect's `render` does. Where the bundle adds
// `rateLimit{cost}` to each query as it sends it, the written queries carry it too. With
// `prefixes` (comma-separated, such as `_0_,_1_`), it renders each document as an alias batch, as
// `GraphQLResolver.aliased` sends one, with one slice per prefix. The script reads the bundle as
// text and runs none of it.
import fs from 'node:fs';

const [bundle, out, prefixList] = process.argv.slice(2);
if (!bundle || !out) {
  console.error('usage: t3code-documents.mjs <server bundle .mjs> <output dir> [prefixes]');
  process.exit(2);
}
const src = fs.readFileSync(bundle, 'utf8');
const prefixes = prefixList ? prefixList.split(',') : [''];
fs.mkdirSync(out, { recursive: true });

// effect/dist/internal/graphql.js: two printed pieces take a space only where two
// non-punctuators would touch, and every odd part of a body is a name to prefix.
const concat = (l, r) => (/[\w"-]$/.test(l) && /^[\w"-]/.test(r) ? `${l} ${r}` : l + r);
const concatAll = (pieces) => pieces.reduce(concat, '');
const renderParts = (parts, prefix) => parts.map((part, i) => (i % 2 === 1 ? prefix + part : part)).join('');
const isShared = (fragment) => fragment.body.length <= 1;
const render = (kind, name, t) =>
  concatAll([
    kind,
    name,
    t.variables.length === 0
      ? ''
      : `(${concatAll(prefixes.flatMap((p) => t.variables.map((v) => `$${p}${v.name}:${v.body}`)))})`,
    t.directives === undefined ? '' : renderParts(t.directives, ''),
    `{${concatAll(
      prefixes.flatMap((p) =>
        t.selections.map((s) => {
          const key = p === '' ? s.alias : `${p}${s.alias ?? s.name}`;
          return `${key === undefined ? '' : `${key}:`}${s.name ?? ''}${renderParts(s.body, p)}`;
        }),
      ),
    )}}`,
    ...t.fragments.flatMap((f) =>
      (isShared(f) ? [''] : prefixes).map((p) => concatAll(['fragment', p + f.name, renderParts(f.body, p)])),
    ),
  ]);

// The template is an object literal of strings and arrays; read it as JSON5-like text.
function literalEnd(s, start) {
  let depth = 0;
  let quote = null;
  for (let i = start; i < s.length; i++) {
    const c = s[i];
    if (quote) {
      if (c === '\\') i++;
      else if (c === quote) quote = null;
    } else if (c === '"' || c === "'" || c === '`') quote = c;
    else if (c === '{') depth++;
    else if (c === '}' && --depth === 0) return i + 1;
  }
  throw new Error('unbalanced template');
}
// Reads the JavaScript string that opens at `start`, decoding its escapes, and returns its value
// and the index after its closing quote. Throws, rather than reading past the end, on a string that
// never closes, and rather than guess, on an escape JavaScript reads differently by context: an
// octal escape, `\8` or `\9`. None of these strings interpolates.
const escapes = {
  b: '\b', f: '\f', n: '\n', r: '\r', t: '\t', v: '\v',
  '\n': '', '\r': '', '\u2028': '', '\u2029': '',
};
const codeEscapes = { x: /[0-9A-Fa-f]{2}/y, u: /\{([0-9A-Fa-f]+)\}|[0-9A-Fa-f]{4}/y };
function readString(s, start) {
  const quote = s[start];
  let value = '';
  for (let i = start + 1; i < s.length; i++) {
    const c = s[i];
    if (c === quote) return { value, end: i + 1 };
    if (quote === '`' && c === '$' && s[i + 1] === '{') throw new Error('interpolated template');
    if (c !== '\\') {
      // A template reads a CRLF or CR line end as LF.
      if (quote === '`' && c === '\r') {
        value += '\n';
        if (s[i + 1] === '\n') i++;
      } else value += c;
      continue;
    }
    if (++i >= s.length) break;
    const e = s[i];
    if (Object.hasOwn(codeEscapes, e)) {
      const digits = codeEscapes[e];
      digits.lastIndex = i + 1;
      const m = digits.exec(s);
      const point = m === null ? NaN : parseInt(m[1] ?? m[0], 16);
      if (!(point <= 0x10ffff)) throw new Error(`bad \\${e} escape`);
      value += String.fromCodePoint(point);
      i += m[0].length;
    } else if (/[1-9]/.test(e) || (e === '0' && /[0-9]/.test(s[i + 1] ?? ''))) {
      throw new Error(`unsupported escape \\${e}`);
    } else {
      // `\0` is NUL; a backslash before a line end continues the line.
      value += e === '0' ? '\0' : (escapes[e] ?? e);
      if (e === '\r' && s[i + 1] === '\n') i++;
    }
  }
  throw new Error('unterminated string');
}
// Quotes bare keys and drops trailing commas, outside strings only, so JSON.parse can read it.
function parseTemplate(text) {
  let json = '';
  for (let i = 0; i < text.length; ) {
    const c = text[i];
    if (c === '"' || c === "'" || c === '`') {
      const { value, end } = readString(text, i);
      json += JSON.stringify(value);
      i = end;
    } else if (/[A-Za-z_$]/.test(c)) {
      const word = /^[\w$]+/.exec(text.slice(i))[0];
      json += `"${word}"`;
      i += word.length;
    } else if (c === ',' && /^,\s*[}\]]/.test(text.slice(i))) {
      i++;
    } else {
      json += c;
      i++;
    }
  }
  return JSON.parse(json);
}

// An unminified bundle calls `query$1("Name", {document: …})` and `mutation(…)`. A minified one
// renames both functions, so the one that defines `PullRequestCore` marks the queries and the one
// that defines `MergePullRequest` the mutations. An operation any other function defines could be
// either, or render another way, so the script refuses it rather than guess.
const readable = /(?:query\$\d*|mutation)\("([A-Za-z]+)", \{\s*document: (["{])/g;
const minified = /\(`([A-Za-z]+)`,\{document:([`{])/g;
const operations = [];
for (let m; (m = readable.exec(src)); ) {
  operations.push({ kind: m[0].startsWith('query') ? 'query' : 'mutation', name: m[1], at: m.index + m[0].length - 1 });
}
if (operations.length === 0) {
  const found = [];
  for (let m; (m = minified.exec(src)); ) {
    const callee = /[\w$]+$/.exec(src.slice(Math.max(0, m.index - 64), m.index))?.[0];
    found.push({ callee, name: m[1], at: m.index + m[0].length - 1 });
  }
  const definer = (name) => {
    const callees = new Set(found.filter((f) => f.name === name).map((f) => f.callee));
    if (callees.size > 1 || callees.has(undefined)) throw new Error(`can't tell which function defines ${name}`);
    return [...callees][0];
  };
  const query = definer('PullRequestCore');
  const mutation = definer('MergePullRequest');
  if (query === undefined) throw new Error('no PullRequestCore in the bundle');
  if (query === mutation) throw new Error(`${query} defines both PullRequestCore and MergePullRequest`);
  for (const f of found) {
    const kind = f.callee === query ? 'query' : mutation !== undefined && f.callee === mutation ? 'mutation' : null;
    if (kind === null) throw new Error(`can't tell whether ${f.name} is a query or a mutation: ${f.callee} defines it`);
    operations.push({ kind, name: f.name, at: f.at });
  }
}
// T3 Code's GitHubGraphQlAuth, which leaves mutations as they are:
// `query.replace(/^query \w+(?:\([^{}]*\))?\{/, '$&rateLimit{cost} ')`.
const costed = ['`', "'", '"'].some((quote) => src.includes(`${quote}$&rateLimit{cost} ${quote}`));
const send = (kind, document) =>
  kind === 'query' && costed ? document.replace(/^query \w+(?:\([^{}]*\))?\{/, '$&rateLimit{cost} ') : document;
// Reads every document before writing any, so a refusal leaves no partial set behind.
const documents = operations.map(({ kind, name, at }) => {
  if (src[at] === '{') return { kind, name, document: render(kind, name, parseTemplate(src.slice(at, literalEnd(src, at)))) };
  const document = readString(src, at).value;
  if (!new RegExp(`^${kind} ${name}(?![\\w$])`).test(document)) {
    throw new Error(`${name} is defined as a ${kind}, but its document isn't a ${kind} named ${name}`);
  }
  return { kind, name, document };
});
for (const { kind, name, document } of documents) {
  fs.writeFileSync(`${out}/${kind}-${name}.graphql`, `${send(kind, document)}\n`);
}
console.log(`${documents.length} documents${costed ? ', queries with rateLimit{cost}' : ''}`);
