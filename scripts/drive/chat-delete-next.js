// Helpers for chat-folders.json's "what opens after a delete" steps: conversations made by name
// (in a folder or not, one the current conversation of an ongoing folder), and the page's state
// after a delete read back by those names: which one is open (?t=, the row marked current, the
// transcript's title) and where the focus is.
window.__dn = {
  async j(u, b) {
    const r = await fetch(u, {
      method: b === undefined ? 'GET' : 'POST',
      headers: { 'content-type': 'application/json' },
      body: b === undefined ? undefined : JSON.stringify(b),
    });
    return r.json();
  },
  ids() { return JSON.parse(sessionStorage.getItem('dn-ids') || '{}'); },
  name(id) {
    const ids = this.ids();
    return Object.keys(ids).find((k) => String(ids[k]) === String(id)) || (id == null ? null : '#' + id);
  },
  // spec: [[name, folder name or null], ...], made in that order a second apart, so the list
  // shows the last one first. A folder named "ongoing:<name>" is an ongoing conversation whose
  // current conversation is the one made in it.
  async setup(spec) {
    const f = await this.j('/chat/api/folders');
    for (const x of f.folders) await this.j('/chat/api/folders/' + x.id + '/delete', { threads: 'delete' });
    const t = await this.j('/chat/api/threads?archived=all');
    for (const x of t.threads) await this.j('/chat/api/threads/' + x.id + '/delete', {});
    const folders = {};
    const ids = {};
    for (const [n, fname] of spec) {
      let fid = null;
      if (fname) {
        if (!(fname in folders)) {
          const ongoing = fname.startsWith('ongoing:');
          const body = { name: ongoing ? fname.slice(8) : fname };
          if (ongoing) Object.assign(body, { defaults: { model_alias: 'fake-echo' }, ongoing: { idle_minutes: 0 } });
          folders[fname] = (await this.j('/chat/api/folders', body)).id;
        }
        fid = folders[fname];
      }
      let id;
      if (fname && fname.startsWith('ongoing:')) {
        id = (await this.j('/chat/api/folders/' + fid + '/current', {})).thread.id;
      } else {
        id = (await this.j('/chat/api/threads', { model_alias: 'fake-echo', kind: 'chat', folder_id: fid })).id;
      }
      await this.j('/chat/api/threads/' + id + '/title', { title: 'Del ' + n });
      ids[n] = id;
      await new Promise((r) => setTimeout(r, 1100));
    }
    sessionStorage.setItem('dn-ids', JSON.stringify(ids));
    return JSON.stringify(ids);
  },
  row(n) { return document.querySelector('.thread-row[data-thread="' + this.ids()[n] + '"]'); },
  // Opens it as a click on its row does, and waits until it shows.
  async open(n) {
    this.row(n).click();
    const want = String(this.ids()[n]);
    for (let i = 0; i < 100; i++) {
      if (new URLSearchParams(location.search).get('t') === want && document.querySelector('.chat-col')) return n;
      await new Promise((r) => setTimeout(r, 100));
    }
    return 'not opened';
  },
  // Its row's menu opened from the keyboard and its Delete… pressed: the dialog asks.
  focusRow(n) { this.row(n).focus(); return document.activeElement === this.row(n); },
  pressDelete() {
    const it = [...document.querySelectorAll(':popover-open .menu-item')].find((e) => e.textContent.trim() === 'Delete…');
    if (!it) return false;
    it.click();
    return true;
  },
  // Every delete request answers 500 while on.
  failDeletes(on) {
    if (!window.__dnFetch) window.__dnFetch = window.fetch;
    const real = window.__dnFetch;
    window.fetch = on
      ? (u, init) => (String(u).includes('/delete')
        ? Promise.resolve(new Response('{"error":{"message":"refused for the check"}}', { status: 500, headers: { 'content-type': 'application/json' } }))
        : real(u, init))
      : real;
    return on;
  },
  // {open, current, focus}: the open conversation by ?t= ("none" without one), the row marked
  // current, and the focus (a row's name, "search", "composer", or the element's tag).
  state() {
    const t = new URLSearchParams(location.search).get('t');
    const cur = document.querySelector('.thread-row[aria-current="true"]');
    const a = document.activeElement;
    let focus = a ? a.tagName.toLowerCase() : 'none';
    if (a && a.matches('.thread-row')) focus = this.name(a.getAttribute('data-thread'));
    else if (a && a.matches('input[type=search]') && a.closest('.thread-list, .dock')) focus = 'search';
    else if (a && a.matches('.composer-input')) focus = 'composer';
    return JSON.stringify({
      open: t ? this.name(t) : 'none',
      current: cur ? this.name(cur.getAttribute('data-thread')) : null,
      focus,
    });
  },
};
'helpers loaded';
