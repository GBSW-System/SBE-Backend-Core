// Run with Node 22+ via node --test scripts/test_student_home.cjs. No server or account needed.
'use strict';

const assert = require('node:assert/strict');
const {readFileSync} = require('node:fs');
const {join} = require('node:path');
const {test} = require('node:test');
const {setImmediate: flush} = require('node:timers/promises');
const {Script} = require('node:vm');
const {createPage} = require('./integration/home.cjs');

const script = new Script(readFileSync(join(__dirname, '../src/main/resources/static/student/home.js'), 'utf8'));
const list = 'me/notifications?limit=6';
const count = 'me/notifications/unread-count';
const firstSix = Array.from({length: 6}, (_, i) => ({id: 9 - i, readAtUnixSeconds: i < 2 ? 100 : null}));
const paged = {items: firstSix, nextBeforeId: 4};

function home(routes) {
    const calls = [];
    async function fetch(url, {signal, method}) {
        const path = url.pathname.slice('/api/sbe/'.length) + url.search;
        calls.push({path, signal, method});
        const data = path === 'auth/login' ? {accessToken: 'fixture'}
            : path in routes ? await routes[path]() : {items: []};
        const status = typeof data === 'number' ? data : 200;
        return {status, ok: status < 300, json: async () => data};
    }
    const page = createPage(script, fetch);
    return {
        ...page, calls,
        login: async () => { await page.login(); await flush(); },
        refresh: async () => { page.el('refresh').click(); await flush(); }
    };
}

test('complete inbox derives the exact count on login, read, and refresh', async () => {
    let items = firstSix;
    const page = home({
        [list]: () => ({items}),
        'me/notifications/7/read': () => {
            items = items.map(item => item.id === 7 ? {...item, readAtUnixSeconds: 200} : item);
            return 204;
        }
    });
    await page.login();
    assert.equal(page.calls.filter(call => call.method === 'GET').length, 5);
    assert.equal(page.el('unread-count').textContent, '안 읽은 알림 4개');
    await page.rows('inbox')[2].children[1].click();
    assert.equal(page.el('unread-count').textContent, '안 읽은 알림 3개');
    assert.deepEqual(page.calls.slice(6).map(call => call.path), ['me/notifications/7/read', list]);
    items = [];
    await page.refresh();
    assert.equal(page.el('unread-count').textContent, '안 읽은 알림 0개');
    assert.equal(page.calls.filter(call => call.path === count).length, 0);
});

test('paginated inbox uses the service total and later refreshes start both requests in parallel', async () => {
    const total = Promise.withResolvers();
    const routes = {[list]: () => paged, [count]: () => total.promise};
    const page = home(routes);
    await page.login();
    const row = page.rows('inbox')[0];
    assert.ok(row);
    assert.equal(page.el('unread-count').hidden, true);
    total.resolve({count: 7});
    await flush();
    assert.equal(page.rows('inbox')[0], row);
    assert.equal(page.el('unread-count').textContent, '안 읽은 알림 7개');
    const pending = Promise.withResolvers();
    routes[list] = () => pending.promise;
    await page.refresh();
    assert.equal(page.calls.filter(call => call.path === count).length, 2);
    pending.resolve(paged);
    await flush();
    assert.equal(page.rows('inbox').length, 6);
});

test('a slow or failed list does not block the other cards or suppress a valid total', async () => {
    const pending = Promise.withResolvers();
    const page = home({[list]: () => pending.promise, [count]: () => ({count: 2})});
    await page.login();
    assert.equal(page.el('inbox')['aria-busy'], 'true');
    for (const id of ['announcements', 'dates', 'applications']) {
        assert.equal(page.el(id)['aria-busy'], undefined);
        assert.ok(page.status(id));
    }
    pending.resolve(503);
    await flush();
    assert.match(page.status('inbox'), /일부/);
    assert.equal(page.el('unread-count').textContent, '안 읽은 알림 2개');
});

test('a failed count keeps the paginated list, a 401 clears the session', async () => {
    const routes = {[list]: () => paged, [count]: () => 503};
    const page = home(routes);
    await page.login();
    assert.equal(page.rows('inbox').length, 6);
    assert.equal(page.el('unread-count').hidden, true);
    assert.match(page.status('inbox'), /일부/);
    routes[count] = () => 401;
    await page.refresh();
    assert.equal(page.el('dashboard').hidden, true);
    assert.equal(page.rows('inbox').length, 0);
});

test('a late 401 clears the preview and invalidates the session', async () => {
    const total = Promise.withResolvers();
    const page = home({[list]: () => paged, [count]: () => total.promise});
    await page.login();
    assert.equal(page.rows('inbox').length, 6);
    total.resolve(401);
    await flush();
    assert.equal(page.rows('inbox').length, 0);
    assert.equal(page.el('dashboard').hidden, true);
    assert.equal(page.calls.filter(call => call.path === 'auth/logout').length, 1);
});

test('the server total covers incomplete data and fresh complete pages recover locally', async () => {
    const routes = {[list]: () => ({items: [{id: 1}, null]}), [count]: () => ({count: 2})};
    const page = home(routes);
    await page.login();
    assert.equal(page.el('unread-count').textContent, '안 읽은 알림 2개');
    routes[list] = () => ({items: [], nextBeforeId: null});
    routes[count] = () => 503;
    await page.refresh();
    assert.equal(page.el('unread-count').textContent, '안 읽은 알림 0개');
    await page.refresh();
    assert.equal(page.calls.filter(call => call.path === count).length, 2);
});

test('expired list does not fetch a count or retain session data', async () => {
    const page = home({[list]: () => 401});
    await page.login();
    assert.equal(page.el('dashboard').hidden, true);
    assert.ok(!page.calls.some(call => call.path === count));
    assert.ok(page.calls.some(call => call.path === 'auth/logout'));
});

test('logout cancels pending work and stale responses cannot affect the next session', async () => {
    const pending = Promise.withResolvers();
    const routes = {[list]: () => pending.promise};
    const page = home(routes);
    await page.login();
    page.el('logout').click();
    assert.ok(page.calls.find(call => call.path === list).signal.aborted);
    routes[list] = () => ({items: [{id: 1}]});
    await page.login();
    pending.resolve(paged);
    await flush();
    assert.equal(page.rows('inbox').length, 1);
    assert.equal(page.el('unread-count').textContent, '안 읽은 알림 1개');
    assert.ok(!page.calls.some(call => call.path === count));
});
