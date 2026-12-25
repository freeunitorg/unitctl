'use strict';
/*
 * Advice on a FreeUnit configuration by fixed rules, for any page that shows one. No page code and no texts here; engine.js has to be loaded before.
 * ADVISE(config) takes the object of GET /config and returns [{rule, path, level}], level is 'warning' or 'advice'. Texts by rule: TEXTS below, English keys of lang/.
 *   types      a PHP file can leave as source: tried with made-up names of files, also in the folders that a rule leaves out
 *   processes  an application has one process only
 *   cache      files go out without "response_headers"
 * What the engine does not know (scripts in the configuration, "destination") gives no advice instead of a guess.
 */
const ADVISE = (() => {
  const E = typeof Engine !== 'undefined' ? Engine : require('./engine.js');
  /* Every action that gives out files, with its place, also one inside a "fallback". */
  function shares(config) {
    const out = [], look = (a, path) => { if (a?.share) out.push({action: a, path}); if (a?.fallback) look(a.fallback, path + '/fallback'); };
    const lists = Array.isArray(config.routes) ? [['', config.routes]] : Object.entries(config.routes || {}).map(([k, v]) => ['/' + k, v]);
    for (const [name, steps] of lists) steps.forEach((s, i) => look(s.action, `/routes${name}/${i}/action`));
    return out;
  }
  /* The shares that give out the source of a PHP file. The disk is made up: any file is there. */
  function leaks(config) {
    if (!Object.values(config.applications || {}).some(a => /^php/.test(a.type))) return [];
    const root = E.parse(JSON.stringify(config)), places = shares(config).map(s => ({...s, node: E.get(root, ...s.path.slice(1).split('/'))})), found = new Set();
    const steps = (Array.isArray(config.routes) ? config.routes : Object.values(config.routes || {}).flat()), left = steps.flatMap(s => [s.match?.uri ?? []].flat()).filter(p => p[0] === '!' && /^!\/?[^~]*\*$/.test(p));
    const names = ['/probe.php', ...left.map(p => p.slice(1).replace(/\*$/, 'probe.php').replace(/\*/g, '')).filter(p => p[0] === '/')];
    for (const listener of Object.keys(config.listeners || {})) for (const target of names) {
      const r = E.send(root, {target}, {files: [], open: true}, listener), last = r.trace.at(-1);
      if (r.end.kind === 'ask' && /\.php$/.test(r.end.file)) for (const p of places) if (p.node === last.node) found.add(p.path);
    }
    return [...found];
  }
  function advise(config) {
    return [...leaks(config).map(p => ({rule: 'types', path: p + '/types', level: 'warning'})),
      ...Object.entries(config.applications || {}).filter(([, a]) => a.processes === undefined || a.processes === 1).map(([name]) => ({rule: 'processes', path: `/applications/${name}/processes`, level: 'advice'})),
      ...shares(config).filter(s => !s.action.response_headers).map(s => ({rule: 'cache', path: s.path + '/response_headers', level: 'advice'}))];
  }
  const TEXTS = {
    types: ['Give out only known types of files', 'Now anyone can read the source of {f}. With a list of types the share refuses it, and the request goes to the framework.'],
    processes: ['Let several processes work', 'Without “processes” there is one process of the application, and visitors wait for each other. In a trial four slow requests at once took 1.6 s, with this setting 0.4 s. Eight is only an example: take as many as fit into the memory.'],
    cache: ['Let the browser keep files', 'The browser may then keep files for an hour and does not ask for them again. Take longer only for files that get a new name with each change.']
  };
  return Object.assign(advise, {shares: c => shares(c).map(s => s.action), TEXTS});
})();
if (typeof module !== 'undefined') module.exports = ADVISE;
