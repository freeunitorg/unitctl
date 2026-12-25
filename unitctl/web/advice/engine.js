'use strict';
/* The rules of the FreeUnit router, enough for a map: read a configuration, check it, and follow one request.
   Written after src/nxt_http_route.c, nxt_http_static.c and nxt_conf_validation.c (freeunit master 0ae73b7).
   check/parity.py sends the same requests to a real unitd. What this file does not know it answers with
   {unknown}, never with a guess. No page code here: it runs in Node too. */
const Engine = (() => {
  /* ---- JSON with positions. FreeUnit also takes comments and a comma before a closing bracket. ---- */
  function parse(text) {
    let i = 0;
    const fail = (say, at = i) => { const b = text.slice(0, at).split('\n'); throw {json: true, say, at, line: b.length, column: b.at(-1).length + 1}; };
    function skip() {
      for (;;) {
        while (' \t\r\n'.includes(text[i]) && i < text.length) i++;
        if (text.startsWith('//', i)) { while (i < text.length && text[i] !== '\n') i++; }
        else if (text.startsWith('/*', i)) { const e = text.indexOf('*/', i + 2); if (e < 0) fail('A comment has no end.'); i = e + 2; }
        else return;
      }
    }
    function string() {
      const from = i++;
      while (i < text.length && text[i] !== '"') { if (text[i] === '\n') fail('A line ends inside quotes.', from); i += text[i] === '\\' ? 2 : 1; }
      if (i >= text.length) fail('Closing quotes are missing.', from);
      i++;
      try { return JSON.parse(text.slice(from, i).replace(/\t/g, '\\t')); } catch (e) { fail('This text in quotes is not valid JSON.', from); }
    }
    function value() {
      skip();
      const from = i, c = text[i];
      let node;
      if (c === '{') {
        node = {t: 'object', m: new Map()}; i++;
        for (;;) {
          skip();
          if (text[i] === '}') { i++; break; }
          if (i >= text.length) fail('A closing brace } is missing.');
          if (text[i] !== '"') fail('A name in double quotes is expected here.');
          const kf = i, k = string(), kt = i;
          if (node.m.has(k)) fail('The same name stands here twice.', kf);
          skip();
          if (text[i] !== ':') fail('A colon is expected here.');
          i++;
          const v = value(); v.key = [kf, kt]; node.m.set(k, v);
          skip();
          if (text[i] === ',') { i++; continue; }
          if (text[i] === '}') { i++; break; }
          fail(i >= text.length ? 'A closing brace } is missing.' : 'A comma or a closing brace } is expected here.');
        }
      } else if (c === '[') {
        node = {t: 'array', a: []}; i++;
        for (;;) {
          skip();
          if (text[i] === ']') { i++; break; }
          if (i >= text.length) fail('A closing bracket ] is missing.');
          node.a.push(value());
          skip();
          if (text[i] === ',') { i++; continue; }
          if (text[i] === ']') { i++; break; }
          fail(i >= text.length ? 'A closing bracket ] is missing.' : 'A comma or a closing bracket ] is expected here.');
        }
      } else if (c === '"') node = {t: 'string', v: string()};
      else {
        const w = /^(true|false|null|-?(0|[1-9]\d*)(\.\d+)?([eE][+-]?\d+)?)(?![\w.])/.exec(text.slice(i, i + 40));
        if (!w) fail(i >= text.length ? 'The text ends too early.' : 'A value is expected here.');
        i += w[0].length;
        const v = JSON.parse(w[0]);
        node = {t: v === null ? 'null' : typeof v, v};
      }
      node.from = from; node.to = i;
      return node;
    }
    const root = value();
    skip();
    if (i < text.length) fail('Something is left after the end of the configuration.');
    return root;
  }
  const get = (n, ...path) => { for (const k of path) { if (!n) return; n = n.t === 'object' ? n.m.get(k) : n.t === 'array' ? n.a[k] : undefined; } return n; };
  const list = n => !n ? [] : n.t === 'array' ? n.a : [n];

  /* ---- The check before the configuration is taken. Messages in quotes are those of FreeUnit. ---- */
  const KNOWN = {
    root: ['settings', 'listeners', 'routes', 'applications', 'upstreams', 'access_log'],
    listener: ['pass', 'application', 'forwarded', 'client_ip', 'backlog', 'tls'],
    route: ['match', 'action'],
    match: ['method', 'scheme', 'host', 'source', 'destination', 'uri', 'query', 'arguments', 'headers', 'cookies', 'if'],
    pass: ['pass'], return: ['return', 'location'], proxy: ['proxy'],
    share: ['share', 'index', 'types', 'fallback', 'chroot', 'follow_symlinks', 'traverse_mounts']
  };
  const COMMON = ['rewrite', 'response_headers'], ACTIONS = ['pass', 'return', 'share', 'proxy'];
  const A = {object: 'an object', array: 'an array', string: 'a string', number: 'an integer number', boolean: 'a boolean', null: 'a null'};
  const segments = pass => { const s = pass.split('/'); return s.length > 3 || s.some(x => !x) ? null : s.map(x => { try { return decodeURIComponent(x); } catch (e) { return x; } }); };
  function leads(root, pass) {
    const s = segments(pass);
    if (!s) return false;
    if (s[0] === 'applications') return !!(s[1] && get(root, 'applications', s[1]) && (!s[2] || get(root, 'applications', s[1], 'targets', s[2])));
    if (s[0] === 'upstreams') return !!(s[1] && !s[2] && get(root, 'upstreams', s[1]));
    if (s[0] === 'routes') return !s[2] && (s[1] ? get(root, 'routes')?.t === 'object' && !!get(root, 'routes', s[1]) : get(root, 'routes')?.t === 'array');
    return false;
  }
  /* PCRE and the browser agree on the common part. A leading (?i) is turned into a flag. */
  function regex(src) { const m = /^\(\?i\)/.exec(src); try { return new RegExp(src.slice(m ? 4 : 0), m ? 'i' : ''); } catch (e) { return null; } }
  function check(root) {
    const bad = [];
    const add = (node, detail, path) => bad.push({node, detail, path});
    const type = (n, name, want, path) => { if (want.includes(n.t)) return true; add(n, `The "${name}" value must be ${want.length > 1 ? 'either ' : ''}${want.map(w => A[w]).join(' or ')}, but not ${A[n.t]}.`, path); return false; };
    const names = (n, known, path) => { let ok = true; for (const [k, v] of n.m) if (!known.includes(k)) { add(v, `Unknown parameter "${k}".`, path); ok = false; } return ok; };
    if (root.t !== 'object') { add(root, `The configuration must be an object, but not ${A[root.t]}.`, ''); return bad; }
    names(root, KNOWN.root, '/');
    const pass = (n, path) => {
      if (!type(n, 'pass', ['string'], path) || /[$`]/.test(n.v)) return;
      if (!segments(n.v)) add(n, `Request "pass" value "${n.v}" is invalid.`, path);
      else if (!leads(root, n.v)) add(n, `Request "pass" points to invalid location "${n.v}".`, path);
    };
    function action(n, path) {
      if (!type(n, path.split('/').at(-1), ['object'], path)) return;
      const has = ACTIONS.filter(k => n.m.has(k));
      if (has.length !== 1) { add(n, has.length ? 'The "action" object must have just one of "pass", "return", "share", or "proxy" options set.' : 'The "action" object must have either "pass", "return", "share", or "proxy" option set.', path); return; }
      names(n, [...KNOWN[has[0]], ...COMMON], path);
      const v = n.m.get(has[0]);
      if (has[0] === 'pass') pass(v, path + '/pass');
      if (has[0] === 'return') type(v, 'return', ['number'], path + '/return');
      if (has[0] === 'share') { type(v, 'share', ['string', 'array'], path + '/share'); if (n.m.has('fallback')) action(n.m.get('fallback'), path + '/fallback'); }
      if (has[0] === 'proxy' && type(v, 'proxy', ['string'], path + '/proxy') && !/^http:\/\/./.test(v.v)) add(v, `The "proxy" address is invalid "${v.v}"`, path + '/proxy');
    }
    function pattern(p, key, path) {
      if (p.t !== 'string') { add(p, `The "match" pattern for "${key}" must be strings.`, path); return; }
      const s = p.v.replace(/^!/, '');
      if (s[0] === '~') { if (!regex(s.slice(1))) p.odd = true; }
      else if (s.includes('**')) add(p, 'The "match" pattern must not contain double "*" markers.', path);
    }
    function steps(n, path) {
      if (!type(n, path.split('/').at(-1), ['array'], path)) return;
      n.a.forEach((r, i) => {
        const at = `${path}/${i}`;
        if (r.t !== 'object') { add(r, 'The "routes" array must contain only object values.', at); return; }
        names(r, KNOWN.route, at);
        const m = r.m.get('match'), a = r.m.get('action');
        if (m && type(m, 'match', ['object'], at + '/match') && names(m, KNOWN.match, at + '/match'))
          for (const [k, v] of m.m) {
            if (k === 'if') continue;
            const set = ['arguments', 'headers', 'cookies'].includes(k);
            if (!type(v, k, k === 'scheme' ? ['string'] : [set ? 'object' : 'string', 'array'], `${at}/match/${k}`)) continue;
            for (const p of list(v)) if (set && p.t === 'object') for (const q of p.m.values()) list(q).forEach(x => pattern(x, k, `${at}/match/${k}`)); else if (!set) pattern(p, k, `${at}/match/${k}`);
          }
        if (!a) add(r, 'Failed to apply new configuration.', at); else action(a, at + '/action');
      });
    }
    const L = root.m.get('listeners'), R = root.m.get('routes');
    if (L && type(L, 'listeners', ['object'], '/listeners')) for (const [k, v] of L.m) {
      const at = '/listeners/' + k;
      if (!type(v, k, ['object'], at)) continue;
      if (!/^unix:./.test(k) && !/^(\*|[\d.]+|\[[\da-fA-F:.]+\]):\d{1,5}$/.test(k)) add(v, `The listener address "${k}" is invalid.`, at);
      names(v, KNOWN.listener, at);
      const p = v.m.get('pass');
      if (p) pass(p, at + '/pass'); else if (!v.m.has('application')) add(v, `The listener "${k}" must have either "pass" or "application" option set.`, at);
    }
    if (R && type(R, 'routes', ['array', 'object'], '/routes')) { if (R.t === 'array') steps(R, '/routes'); else for (const [k, v] of R.m) steps(v, '/routes/' + k); }
    return bad;
  }

  /* ---- One request ---- */
  /* The path as the router sees it: decoded, "//", "/./" and "/../" folded. null: the server answers 400. */
  function normal(raw) {
    let s = '';
    const bytes = new TextEncoder().encode(raw), out = [];
    for (let i = 0; i < bytes.length; i++) {
      if (bytes[i] !== 37) { out.push(bytes[i]); continue; }
      const h = String.fromCharCode(bytes[i + 1], bytes[i + 2]);
      if (!/^[\da-fA-F]{2}$/.test(h) || h === '00') return null;
      out.push(parseInt(h, 16)); i += 2;
    }
    s = new TextDecoder().decode(new Uint8Array(out));
    if (s[0] !== '/') return null;
    const parts = s.split('/').slice(1), keep = [];
    for (let i = 0; i < parts.length; i++) {
      const p = parts[i], last = i === parts.length - 1;
      if (p === '..') { if (!keep.length) return null; keep.pop(); if (last) keep.push(''); }
      else if (p === '.' || p === '') { if (last) keep.push(''); }
      else keep.push(p);
    }
    return '/' + keep.join('/');
  }
  const plus = s => { s = s.replace(/\+/g, ' '); try { return decodeURIComponent(s); } catch (e) { return s; } };
  function request({method = 'GET', host = 'localhost', target = '/', headers = [], tls = false, source = '127.0.0.1'}) {
    const [, raw, q] = /^([^?#]*)\??([^#]*)/.exec(target);
    const hs = headers.map(h => [h[0].toLowerCase(), h[1]]);
    return {method, target, path: normal(raw), query: plus(q || ''), tls, source, host: host.toLowerCase().replace(/:\d*$/, '').replace(/\.$/, ''),
            headers: [['host', host], ...hs],
            args: (q || '').split('&').filter(Boolean).map(a => { const i = a.indexOf('='); return i < 0 ? [plus(a), ''] : [plus(a.slice(0, i)), plus(a.slice(i + 1))]; }),
            cookies: hs.filter(h => h[0] === 'cookie').flatMap(h => h[1].split(';')).map(c => c.trim().split(/=(.*)/s)).filter(c => c.length > 1).map(c => [c[0], c[1]])};
  }
  class Unknown extends Error {}
  function fill(tpl, r, enc = x => x) {
    if (tpl.includes('`')) throw new Unknown('njs');
    return tpl.replace(/\$(?:\{(\w+)\}|(\w+))/g, (all, a, b) => {
      if (r.proxied && (a || b) === 'remote_addr') throw new Unknown(r.proxied);
      const v = a || b, simple = {uri: r.path, host: r.host, method: r.method, request_uri: r.target, remote_addr: r.source, dollar: '$'};
      if (v in simple) return enc(simple[v]);
      const m = /^(arg|header|cookie)_(.+)$/.exec(v);
      if (!m) throw new Unknown('$' + v);
      const from = {arg: r.args, header: r.headers, cookie: r.cookies}[m[1]], name = m[1] === 'header' ? m[2].toLowerCase().replace(/_/g, '-') : m[2];
      const hit = from.filter(x => x[0] === name).at(-1);
      return enc(hit ? hit[1] : '');
    });
  }
  /* One pattern, without its "!". "*" stands for any text. */
  function star(p, s, nocase) {
    if (nocase) { p = p.toLowerCase(); s = s.toLowerCase(); }
    const parts = p.split('*');
    if (parts.length === 1) return p === s;
    const head = parts.shift(), tail = parts.pop();
    if (s.length < head.length + tail.length || !s.startsWith(head) || !s.endsWith(tail)) return false;
    s = s.slice(head.length, s.length - tail.length);
    for (const m of parts) { const i = s.indexOf(m); if (i < 0) return false; s = s.slice(i + m.length); }
    return true;
  }
  /* A list: every "!" must hold, and one of the others must match. Returns {ok, by}: the pattern that decided. */
  function patterns(node, s, {nocase, decode} = {}) {
    const all = list(node), sorted = [...all.filter(p => p.v[0] === '!'), ...all.filter(p => p.v[0] !== '!')];
    if (!sorted.length) return {ok: true, by: null};
    let last;
    for (const n of sorted) {
      const not = n.v[0] === '!', p = not ? n.v.slice(1) : n.v;
      let hit;
      if (p[0] === '~') { const re = regex(p.slice(1)); if (!re) throw new Unknown(n.v); hit = re.test(s); }
      else hit = star(decode ? p.split('*').map(decode).join('*') : p, s, nocase);
      if (hit) return {ok: !not, by: n};
      last = {ok: not, by: null};
    }
    return last;
  }
  const ip4 = s => { const m = /^(\d{1,3})\.(\d{1,3})\.(\d{1,3})\.(\d{1,3})$/.exec(s); return m && m.slice(1).every(x => x < 256) ? m.slice(1).reduce((a, x) => a * 256 + +x, 0) : null; };
  function address(node, s) {
    const me = ip4(s), all = list(node), sorted = [...all.filter(p => p.v[0] === '!'), ...all.filter(p => p.v[0] !== '!')];
    let last = {ok: false, by: null};
    for (const n of sorted) {
      const not = n.v[0] === '!', p = not ? n.v.slice(1) : n.v;
      let hit;
      const c = /^([\d.]+)\/(\d+)$/.exec(p), g = /^([\d.]+)-([\d.]+)$/.exec(p);
      if (me === null) throw new Unknown(s);
      if (c && ip4(c[1]) !== null) { const size = 2 ** (32 - c[2]); hit = Math.floor(me / size) === Math.floor(ip4(c[1]) / size); }
      else if (g && ip4(g[1]) !== null && ip4(g[2]) !== null) hit = me >= ip4(g[1]) && me <= ip4(g[2]);
      else if (ip4(p) !== null) hit = me === ip4(p);
      else throw new Unknown(n.v);
      if (hit) return {ok: !not, by: n};
      last = {ok: not, by: null};
    }
    return last;
  }
  /* The named values: headers, arguments, cookies. An array of objects means "one of them". */
  function table(node, pairs, nocase, decode) {
    let last = {ok: true, by: null};
    for (const set of list(node)) {
      last = {ok: true, by: null};
      for (const [k, v] of set.m) {
        const name = nocase ? k.toLowerCase() : decode ? decode(k) : k, mine = pairs.filter(p => p[0] === name);
        let r = {ok: false, by: null};
        for (const p of mine) { r = patterns(v, p[1], {nocase, decode}); if (!r.ok) break; }
        if (!r.ok) { last = r; break; }
        last = r;
      }
      if (last.ok) return last;
    }
    return last;
  }
  const uri = s => { try { return decodeURIComponent(s); } catch (e) { return s; } };
  function matches(step, r) {
    const m = step.m.get('match');
    if (!m || !m.m.size) return {ok: true, all: true, tests: []};
    const tests = [];
    /* "if" is asked first, the others in the order of the C code */
    for (const k of ['if', 'scheme', 'host', 'uri', 'method', 'headers', 'arguments', 'cookies', 'query', 'source', 'destination']) {
      const v = m.m.get(k);
      if (!v) continue;
      let t, seen = '';
      if (r.proxied && (k === 'source' || k === 'scheme')) throw new Unknown(r.proxied);
      if (k === 'if') { const not = v.v[0] === '!', s = fill(not ? v.v.slice(1) : v.v, r); t = {ok: v.v === '' || ['', '0', 'false', 'null', 'undefined'].includes(s) === not, by: v}; seen = s; }
      else if (k === 'scheme') { t = {ok: r.tls === (v.v.toLowerCase() === 'https'), by: v}; seen = r.tls ? 'https' : 'http'; }
      else if (k === 'host') { if (list(v).some(p => /[^\x00-\x7f]/.test(p.v))) throw new Unknown('host'); t = patterns({t: 'array', a: list(v).map(p => p.v.replace(/^!/, '')[0] === '~' ? p : {...p, v: p.v.toLowerCase(), was: p})}, r.host); if (t.by?.was) t.by = t.by.was; seen = r.host; }
      else if (k === 'uri') { t = patterns(v, r.path, {decode: uri}); seen = r.path; }
      else if (k === 'method') { t = patterns({t: 'array', a: list(v).map(p => p.v.replace(/^!/, '')[0] === '~' ? p : {...p, v: p.v.toUpperCase(), was: p})}, r.method); if (t.by?.was) t.by = t.by.was; seen = r.method; }
      else if (k === 'headers') t = table(v, r.headers, true);
      else if (k === 'arguments') t = table(v, r.args, false, plus);
      else if (k === 'cookies') t = table(v, r.cookies, false);
      else if (k === 'query') { t = patterns(v, r.query, {decode: plus}); seen = r.query; }
      else if (k === 'source') { t = address(v, r.source); seen = r.source; }
      else throw new Unknown('destination');
      tests.push({k, ok: t.ok, by: t.by, seen});
      if (!t.ok) return {ok: false, tests};
    }
    return {ok: true, tests};
  }
  const MIME = {html: 'text/html', htm: 'text/html', css: 'text/css', js: 'application/javascript', mjs: 'application/javascript', txt: 'text/plain', md: 'text/markdown', xml: 'application/xml', json: 'application/json', svg: 'image/svg+xml', png: 'image/png', jpg: 'image/jpeg', jpeg: 'image/jpeg', gif: 'image/gif', webp: 'image/webp', ico: 'image/x-icon', pdf: 'application/pdf', zip: 'application/zip', php: 'application/x-httpd-php', woff2: 'font/woff2'};
  /* disk: {files: [...], none: [...], open: true}: with "open" a file that stands in neither list is asked for. */
  function onDisk(disk, path) {
    path = path.replace(/\/+/g, '/');
    if (disk.files.includes(path)) return 'file';
    if (disk.files.some(f => f.startsWith(path.replace(/\/?$/, '/')))) return path.endsWith('/') ? 'no' : 'dir';
    if (disk.open && !(disk.none || []).includes(path)) return 'ask';
    return 'no';
  }
  /* Follows the request. The trace names the nodes it passed; end is {kind, status?, ...}. */
  function send(root, ask, disk = {files: []}, listener) {
    const r = request(ask), trace = [];
    const done = end => ({trace, end, request: r});
    if (r.path === null) return done({kind: 'status', status: 400, why: 'path'});
    const L = get(root, 'listeners'), name = listener ?? [...(L?.m.keys() || [])][0], from = L?.m.get(name);
    if (!from) return done({kind: 'none'});
    trace.push({at: 'listener', node: from, name});
    try {
      /* a header from a trusted proxy may replace the visitor's address and the scheme */
      for (const k of ['forwarded', 'client_ip']) for (const h of from.m.get(k)?.m.values() || []) if (h.t === 'string' && r.headers.some(x => x[0] === h.v.toLowerCase())) r.proxied = k;
      const old = from.m.get('application');
      let act = {pass: from.m.get('pass') || {t: 'string', v: 'applications/' + old.v}}, hops = 0;
      for (;;) {
        if (++hops > 256) return done({kind: 'loop', status: 500});
        if (act.node?.m.has('rewrite')) {
          const to = normal(fill(act.node.m.get('rewrite').v, r).split('?')[0]);
          if (to === null) return done({kind: 'status', status: 500, why: 'rewrite'});
          trace.push({at: 'rewrite', node: act.node, from: r.path, to}); r.path = to;
        }
        if (act.node && !act.pass) {
          const n = act.node, ret = n.m.get('return'), prox = n.m.get('proxy');
          if (ret) { const l = n.m.get('location'); trace.push({at: 'return', node: n}); return done(l ? {kind: 'redirect', status: ret.v, to: (s => /[^\x21-\x7e]/.test(s) ? encodeURI(s) : s)(fill(l.v, r))} : {kind: 'status', status: ret.v, why: 'return'}); }
          if (prox) { trace.push({at: 'proxy', node: n}); return done({kind: 'proxy', to: prox.v}); }
          for (const k of ['chroot', 'follow_symlinks', 'traverse_mounts']) if (n.m.has(k)) throw new Unknown(k);
          let status = 404;
          if (r.method !== 'GET' && r.method !== 'HEAD') status = 405;
          else for (const s of list(n.m.get('share'))) {
            const p = fill(s.v, r), index = n.m.get('index')?.v ?? 'index.html', name = p.endsWith('/') ? p + index : p;
            if (!p) { status = 404; continue; }
            if (n.m.has('types') && !p.endsWith('/')) { const e = /\.([^./]+)$/.exec(p)?.[1]?.toLowerCase(); if (e && !MIME[e]) throw new Unknown('.' + e); if (!patterns(n.m.get('types'), e ? MIME[e] : '', {nocase: true}).ok) { status = 403; continue; } }
            const is = onDisk(disk, name);
            trace.push({at: 'share', node: n, file: name, is});
            if (is === 'ask') return done({kind: 'ask', file: name});
            if (is === 'file') return done({kind: 'file', status: 200, file: name});
            if (is === 'dir') return done({kind: 'redirect', status: 301, to: encodeURI(r.path).replace(/[?#]/g, encodeURIComponent) + '/' + (/\?[^#]/.test(r.target) ? '?' + /\?([^#]*)/.exec(r.target)[1] : '')});
            status = 404;
          }
          const f = n.m.get('fallback');
          if (!f) return done({kind: 'status', status, why: status === 405 ? 'method' : status === 403 ? 'types' : 'file'});
          trace.push({at: 'fallback', node: f});
          act = {node: f, pass: f.m.get('pass')};
          continue;
        }
        const target = fill(act.pass.v, r, x => encodeURI(x).replace(/[?#]/g, encodeURIComponent));
        if (!leads(root, target)) return done({kind: 'status', status: 404, why: 'pass', to: target});
        const s = segments(target);
        if (s[0] === 'applications') { trace.push({at: 'app', node: get(root, 'applications', s[1]), from: act.node}); return done({kind: 'app', app: s[1], target: s[2] || ''}); }
        if (s[0] === 'upstreams') { trace.push({at: 'upstream', from: act.node}); return done({kind: 'upstream', to: s[1]}); }
        const road = s[1] ? get(root, 'routes', s[1]) : get(root, 'routes');
        trace.push({at: 'road', node: road, name: s[1] || '', from: act.node});
        let next = null;
        for (const [i, step] of road.a.entries()) {
          const m = matches(step, r);
          trace.push({at: 'step', node: step, i, ...m});
          if (m.ok) { next = step.m.get('action'); break; }
        }
        if (!next) { trace.push({at: 'end', node: road}); return done({kind: 'status', status: 404, why: 'nomatch'}); }
        act = {node: next, pass: next.m.get('pass')};
      }
    } catch (e) { if (!(e instanceof Unknown)) throw e; return done({kind: 'unknown', what: e.message}); }
  }
  /* A short text of an answer, to compare two of them. */
  const key = e => e.kind === 'app' ? 'app ' + e.app + (e.target ? '/' + e.target : '') : e.kind === 'file' ? 'file ' + e.file : e.kind === 'redirect' ? e.status + ' ' + e.to
    : e.kind === 'proxy' ? 'proxy ' + e.to : e.kind === 'upstream' ? 'upstream ' + e.to : e.kind === 'status' ? '' + e.status : e.kind === 'loop' ? '500' : e.kind;

  /* ---- Advice, two fixed procedures ---- */
  const roads = root => { const R = get(root, 'routes'); return !R ? [] : R.t === 'array' ? [['', R]] : [...R.m]; };
  /* Does every text of pattern b also match pattern a? Only answers yes when it is sure. */
  function covers(a, b) {
    if (/^!?~/.test(a) || /^!?~/.test(b) || a[0] === '!' || b[0] === '!') return a === b && a[0] !== '!';
    if (a === b || a === '*') return true;
    if (!a.includes('*')) return false;
    if (/^[^*]*\*$/.test(a)) return b.split('*')[0].startsWith(a.slice(0, -1));
    if (/^\*[^*]*$/.test(a)) return b.split('*').at(-1).endsWith(a.slice(1));
    return !b.includes('*') && star(a, b);
  }
  /* Rules that no request can reach, because an earlier rule takes everything they ask for. */
  function dead(root) {
    const out = [];
    for (const [name, road] of roads(root)) if (road.t === 'array') road.a.forEach((step, j) => {
      const mine = get(step, 'match');
      for (let i = 0; i < j; i++) {
        const m = get(road.a[i], 'match');
        const all = !m || !m.m || !m.m.size;
        const inside = !all && mine?.m && [...m.m].every(([k, v]) => ['uri', 'host', 'method'].includes(k) && mine.m.has(k) && list(v).every(p => p.v?.[0] !== '!')
          && list(mine.m.get(k)).some(p => p.v?.[0] !== '!') && list(mine.m.get(k)).filter(p => p.v?.[0] !== '!').every(q => list(v).some(p => covers(p.v ?? '~', q.v ?? '~'))));
        if (all || inside) { out.push({name, road, j, i, all}); return; }
      }
    });
    return out;
  }
  /* The text with step "from" moved to the place "to" of the same list. The steps change places as text, so comments inside them stay. */
  function move(text, road, from, to) {
    const parts = road.a.map(n => text.slice(n.from, n.to)), order = parts.splice(from, 1);
    parts.splice(to, 0, order[0]);
    let out = '', at = 0;
    road.a.forEach((n, i) => { out += text.slice(at, n.from) + parts[i]; at = n.to; });
    return out + text.slice(at);
  }
  const score = (root, probes, disk) => probes.filter(p => key(send(root, p, disk).end) === p.want).length;
  /* Tries every single move and names the one after which most requests get the expected answer. */
  function advise(text, root, probes, disk) {
    const now = score(root, probes, disk);
    let best = null;
    if (now === probes.length) return null;
    for (const [name, road] of roads(root)) for (let f = 0; f < road.a.length; f++) for (let t = 0; t < road.a.length; t++) {
      if (f === t) continue;
      const next = move(text, road, f, t), good = score(parse(next), probes, disk);
      if (good > now && (!best || good > best.good || good === best.good && Math.abs(f - t) < Math.abs(best.from - best.to))) best = {name, from: f, to: t, good, now, text: next};
    }
    return best;
  }
  return {normal, onDisk, parse, check, send, key, get, list, roads, dead, move, advise, score, leads, segments};
})();
if (typeof module !== 'undefined') module.exports = Engine;
