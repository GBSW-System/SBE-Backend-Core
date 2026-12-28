// Node 22+. Run the gateway's own home.js against the disposable integration stack.
// stdin: token line, then a blank line after READY. Never pass credentials as arguments.
'use strict';

const {createInterface} = require('node:readline');
const {Script} = require('node:vm');

const source = new URL('http://127.0.0.1:8080/api/sbe/student/home.js');
const cards = ['inbox', 'announcements', 'dates', 'applications'];

// Only the DOM operations used by home.js are needed. No browser paint time is measured.
class Element {
    children = [];
    classList = {toggle: (name, enabled) => { this[name] = enabled; }};
    addEventListener(name, listener) { this[name] = listener; }
    setAttribute(name, value) { this[name] = value; }
    removeAttribute(name) { delete this[name]; this.changed?.(); }
    append(...nodes) { this.children.push(...nodes); }
    replaceChildren(...nodes) { this.children = nodes; }
    querySelector(name) { return this[name] ??= new Element(); }
    focus() {}
    reset() {}
}

function createPage(script, fetch) {
    const root = new Element();
    const el = id => root.querySelector(id);
    const document = {getElementById: el, createElement: () => new Element(), currentScript: {src: source.href}};
    const ready = Promise.withResolvers();
    for (const id of cards) {
        el(id).changed = () => {
            if (cards.every(name => !el(name)['aria-busy'])) ready.resolve();
        };
    }
    script.runInNewContext({document, window: new Element(), fetch, AbortController, URL, Headers});
    return {
        el, ready: ready.promise,
        login: () => el('login-form').submit({preventDefault() {}}),
        rows: id => el(id).querySelector('.entries').children,
        status: id => el(id).querySelector('.status').textContent,
        failed: () => el('dashboard').hidden || cards.some(id => el(id).querySelector('.status').error)
    };
}

module.exports = {createPage};

async function measure(script, token, screens) {
    const times = [];
    let gets = 0, httpErrors = 0, errors = 0;
    for (let i = 0; i < screens; ++i) {
        const before = httpErrors;
        const page = createPage(script, async (url, options) => {
            if (url.origin !== source.origin || !url.pathname.startsWith('/api/sbe/')) throw new Error();
            if (url.pathname === '/api/sbe/auth/login' && options.method === 'POST') {
                return Response.json({accessToken: token});
            }
            // A failed session must not revoke the benchmark user's real token.
            if (options.method !== 'GET') throw new Error();
            gets++;
            try {
                const signal = AbortSignal.any([options.signal, AbortSignal.timeout(10000)]);
                const response = await fetch(url, {...options, signal, redirect: 'error'});
                if (!response.ok) httpErrors++;
                return response;
            } catch (error) {
                httpErrors++;
                throw error;
            }
        });
        const start = performance.now();
        await page.login();
        await page.ready;
        times.push(performance.now() - start);
        if (page.failed() || httpErrors !== before) errors++;
    }
    times.sort((a, b) => a - b);
    const p95Ms = Number(times[Math.ceil(screens * 0.95) - 1].toFixed(3));
    return {screens, errors, gets, httpErrors, p95Ms};
}

async function main() {
    const screens = Number(process.argv[2]);
    if (!Number.isSafeInteger(screens) || screens < 1) throw new Error();
    const input = createInterface({input: process.stdin, crlfDelay: Infinity});
    try {
        const lines = input[Symbol.asyncIterator]();
        const token = (await lines.next()).value;
        if (!token) throw new Error();
        const response = await fetch(source, {redirect: 'error', signal: AbortSignal.timeout(10000)});
        if (!response.ok) throw new Error();
        const script = new Script(await response.text());
        const warmup = await measure(script, token, 10);
        if (warmup.errors || !warmup.gets) throw new Error();
        console.log('READY');
        if ((await lines.next()).value !== '') throw new Error();
        console.log(JSON.stringify(await measure(script, token, screens)));
    } finally {
        input.close();
    }
}

if (require.main === module) main().catch(() => {
    console.error('Student home probe failed. Check gateway readiness and the fixture session.');
    process.exitCode = 1;
});
