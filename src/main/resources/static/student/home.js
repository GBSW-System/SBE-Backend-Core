(() => {
    'use strict';

    const apiRoot = new URL('../', document.currentScript.src);
    const byId = (id) => document.getElementById(id);
    const loginPanel = byId('login');
    const loginForm = byId('login-form');
    const loginButton = byId('login-button');
    const loginMessage = byId('login-message');
    const dashboard = byId('dashboard');
    const unreadCount = byId('unread-count');
    const sessionActions = byId('session-actions');
    const requests = new Map();
    const statuses = {
        PENDING: '검토 대기', APPROVED: '승인', REJECTED: '반려', CANCELLED: '취소'
    };
    const dateFormat = new Intl.DateTimeFormat('ko-KR', {
        dateStyle: 'medium', timeStyle: 'short', timeZone: 'Asia/Seoul'
    });

    // 실제 계정의 Bearer 토큰과 요청은 열린 페이지에만 둔다.
    let session = null;
    let loginRequest = null;
    const loaders = {
        inbox: loadInbox, announcements: loadAnnouncements, dates: loadDates, applications: loadApplications
    };

    class ApiFailure extends Error {
        constructor(status) {
            super('Student home API request failed');
            this.status = status;
        }
    }

    async function api(path, {token, signal, method = 'GET', body} = {}) {
        const headers = new Headers({Accept: 'application/json'});
        if (token) headers.set('Authorization', 'Bearer ' + token);
        if (body) headers.set('Content-Type', 'application/json');
        const response = await fetch(new URL(path, apiRoot), {
            method, headers, signal, body: body ? JSON.stringify(body) : undefined,
            mode: 'same-origin', credentials: 'omit', cache: 'no-store', redirect: 'error'
        });
        if (!response.ok) throw new ApiFailure(response.status);
        return response.status === 204 ? null : response.json();
    }

    function element(tag, text, className) {
        const node = document.createElement(tag);
        if (typeof text === 'string') node.textContent = text;
        if (className) node.className = className;
        return node;
    }

    function status(node, message, error = false) {
        node.textContent = message;
        node.classList.toggle('error', error);
    }

    const validId = (id) => Number.isSafeInteger(id) && id > 0;
    const text = (value, fallback) => typeof value === 'string' && value.trim() ? value : fallback;

    function time(value) {
        if (!Number.isSafeInteger(value) || value <= 0 || value > 8640000000000) return '';
        return dateFormat.format(value * 1000);
    }

    function entries(page) {
        if (!Array.isArray(page?.items)) throw new Error('Unexpected page');
        return page.items.filter((item) => item && typeof item === 'object');
    }

    function card(id) {
        const root = byId(id);
        return {root, list: root.querySelector('.entries'), message: root.querySelector('.status')};
    }

    function row(title, meta, control) {
        const item = element('li', null, 'row');
        const info = element('div');
        info.append(element('strong', title, 'entry-title'));
        if (meta) info.append(element('span', meta, 'entry-meta'));
        item.append(info);
        if (control) item.append(control);
        return item;
    }

    function revoke(token) {
        if (token) void api('auth/logout', {method: 'POST', token}).catch(() => {});
    }

    function showLogin(message = '', error = false, focus = true) {
        loginRequest?.abort();
        loginRequest = null;
        session?.controller.abort();
        session = null;
        for (const request of requests.values()) request.abort();
        requests.clear();
        for (const id of Object.keys(loaders)) {
            const view = card(id);
            view.root.removeAttribute('aria-busy');
            view.list.replaceChildren();
            status(view.message, '');
        }
        unreadCount.hidden = true;
        unreadCount.textContent = '';
        sessionActions.hidden = true;
        dashboard.hidden = true;
        loginPanel.hidden = false;
        loginForm.reset();
        loginButton.disabled = false;
        status(loginMessage, message, error);
        if (focus) byId('login-id').focus();
    }

    function sessionExpired() {
        const token = session?.token;
        showLogin('로그인 시간이 지났어요. 다시 로그인해 주세요.', true);
        revoke(token);
    }

    loginForm.addEventListener('submit', async (event) => {
        event.preventDefault();
        if (loginRequest) return;
        const request = new AbortController();
        loginRequest = request;
        loginButton.disabled = true;
        status(loginMessage, '로그인하는 중…');
        const passwordInput = byId('password');
        const body = {loginId: byId('login-id').value, password: passwordInput.value};
        passwordInput.value = '';
        try {
            const response = await api('auth/login', {method: 'POST', body, signal: request.signal});
            const token = response?.accessToken;
            if (loginRequest !== request) {
                revoke(token);
                return;
            }
            if (typeof token !== 'string' || !token) throw new Error('Missing access token');
            session = {token, controller: new AbortController()};
            loginForm.reset();
            status(loginMessage, '');
            loginPanel.hidden = true;
            dashboard.hidden = false;
            sessionActions.hidden = false;
            byId('refresh').focus();
            refresh();
        } catch (error) {
            if (loginRequest !== request) return;
            const message = error.status === 401 || error.status === 400 ? '아이디와 비밀번호를 확인해 주세요.'
                : error.status === 429 ? '로그인 시도가 많아요. 잠시 뒤 다시 시도해 주세요.'
                    : '로그인할 수 없어요. 잠시 뒤 다시 시도해 주세요.';
            status(loginMessage, message, true);
        } finally {
            if (loginRequest === request) {
                loginRequest = null;
                loginButton.disabled = false;
            }
        }
    });

    byId('logout').addEventListener('click', () => {
        const token = session?.token;
        showLogin('로그아웃했어요.');
        revoke(token);
    });
    byId('refresh').addEventListener('click', refresh);
    window.addEventListener('pagehide', () => showLogin('', false, false));
    loginButton.disabled = false;

    function refresh() {
        for (const id of Object.keys(loaders)) void refreshCard(id);
    }

    async function refreshCard(id, notice = '') {
        const active = session;
        if (!active) return;
        if (!notice && requests.has(id)) return;
        requests.get(id)?.abort();
        const request = new AbortController();
        requests.set(id, request);
        const view = card(id);
        const current = () => session === active && requests.get(id) === request;
        view.root.setAttribute('aria-busy', 'true');
        status(view.message, '불러오는 중…');
        try {
            let preview;
            const showPreview = (rows) => {
                if (!current()) return;
                preview = rows;
                view.list.replaceChildren(...rows);
                if (id === 'inbox') unreadCount.hidden = true;
            };
            const result = await loaders[id]({token: active.token, signal: request.signal}, showPreview);
            if (!current()) return;
            if (preview !== result.rows) view.list.replaceChildren(...result.rows);
            status(view.message, [notice, result.message].filter(Boolean).join(' '), result.failed);
            if (id === 'inbox') {
                unreadCount.hidden = result.count == null;
                unreadCount.textContent = result.count == null ? '' : '안 읽은 알림 ' + result.count + '개';
            }
        } catch (error) {
            if (!current()) return;
            if (error.status === 401) {
                sessionExpired();
                return;
            }
            view.list.replaceChildren();
            if (id === 'inbox') unreadCount.hidden = true;
            status(view.message, error.status === 403 ? '이 항목을 조회할 권한이 없어요.'
                : '불러오지 못했어요. 새로고침해 주세요.', true);
        } finally {
            if (current()) {
                requests.delete(id);
                view.root.removeAttribute('aria-busy');
            }
        }
    }

    function action(label, title, cardId, path, body) {
        const button = element('button', label);
        button.type = 'button';
        button.setAttribute('aria-label', title + ' ' + label);
        button.addEventListener('click', async () => {
            const active = session;
            if (!active) return;
            button.disabled = true;
            try {
                await api(path, {method: 'PUT', token: active.token, signal: active.controller.signal, body});
                if (session === active) await refreshCard(cardId, '확인했어요.');
            } catch (error) {
                if (session !== active) return;
                if (error.status === 401) sessionExpired();
                else if (error.status === 409) await refreshCard(cardId, '내용이 바뀌었어요. 새 내용을 확인해 주세요.');
                else status(card(cardId).message, '저장하지 못했어요. 다시 시도해 주세요.', true);
            } finally {
                button.disabled = false;
            }
        });
        return button;
    }

    function requiredSession(results) {
        const expired = results.find((item) => item.status === 'rejected' && item.reason.status === 401);
        if (expired) throw expired.reason;
        if (results.every((item) => item.status === 'rejected')) throw results[0].reason;
    }

    function notificationRow(item) {
        const label = text(item.label, '학교 알림');
        const button = item.readAtUnixSeconds == null && validId(item.id)
            ? action('읽음 표시', label, 'inbox', 'me/notifications/' + item.id + '/read') : null;
        return row(label, time(item.createdAtUnixSeconds), button);
    }

    async function loadInbox(options, showPreview) {
        const active = session;
        const loadCount = async () => {
            options.signal.throwIfAborted();
            const response = await api('me/notifications/unread-count', options);
            if (!Number.isSafeInteger(response?.count) || response.count < 0) throw new Error('Invalid count');
            return response.count;
        };
        const page = api('me/notifications?limit=6', options).then((response) => {
            const items = entries(response);
            const rows = items.map(notificationRow);
            // 전체 알림이 첫 페이지에 있으면 같은 응답에서 정확한 수를 얻는다.
            const complete = response.nextBeforeId == null && items.length === response.items.length;
            const count = complete ? items.filter((item) => item.readAtUnixSeconds == null).length : null;
            if (!complete && !active.needsInboxCount) showPreview(rows);
            return {rows, count};
        });
        // 다음 페이지가 있거나 목록 조회가 실패했다면 이후 새로고침은 병렬 처리한다.
        const total = active.needsInboxCount ? loadCount() : page.then(
            ({count}) => count ?? loadCount(),
            (error) => {
                if (error.status === 401) throw error;
                return loadCount();
            }
        );
        const results = await Promise.allSettled([page, total]);
        requiredSession(results);
        const [list, unread] = results;
        if (!options.signal.aborted) active.needsInboxCount = list.value?.count == null;
        const rows = list.value?.rows ?? [];
        const count = list.value?.count ?? unread.value;
        const failed = !list.value || count == null;
        return {rows, count, failed,
            message: failed ? '알림함 일부를 불러오지 못했어요.' : rows.length ? '' : '받은 알림이 없어요.'};
    }

    async function loadAnnouncements(options) {
        const page = await api('me/announcements?limit=20', options);
        const pending = entries(page).filter((item) => item.requiresAcknowledgment && item.acknowledgedAtUnixSeconds == null);
        const rows = pending.slice(0, 6).map((item) => {
            const title = text(item.title, '학교 공지');
            const entry = element('li');
            const detail = element('details');
            detail.append(element('summary', title),
                element('span', time(item.updatedAtUnixSeconds), 'entry-meta'),
                element('p', text(item.body, '공지 본문이 없어요.')));
            if (validId(item.id) && validId(item.revision)) {
                detail.append(action('확인 완료', title, 'announcements',
                    'me/announcements/' + item.id + '/acknowledgment', {revision: item.revision}));
            }
            entry.append(detail);
            return entry;
        });
        const message = rows.length === 0 ? '최근 공지에서 확인할 내용이 없어요.'
            : pending.length > rows.length || page.nextBeforeId != null ? '최근 공지부터 보여 드려요.' : '';
        return {rows, message};
    }

    async function loadDates(options) {
        const from = Math.floor(Date.now() / 1000);
        const until = from + 14 * 86400;
        const results = await Promise.allSettled([
            api('me/calendar?fromUnixSeconds=' + from + '&untilUnixSeconds=' + until, options).then(entries),
            api('application-workflows', options).then(entries)
        ]);
        requiredSession(results);
        const [calendar, forms] = results;
        const upcomingEvents = (calendar.value ?? []).filter((item) => !item.cancelled && item.startAtUnixSeconds >= from)
            .map((item) => ({title: item.title, at: item.startAtUnixSeconds, kind: '일정'}));
        const dueDates = (forms.value ?? []).map((item) => ({title: item.title, at: item.closesAtUnixSeconds, kind: '신청 마감'}));
        const rows = upcomingEvents.concat(dueDates)
            .filter((item) => validId(item.at) && item.at >= from)
            .sort((a, b) => a.at - b.at)
            .slice(0, 6)
            .map((item) => row(text(item.title, item.kind), item.kind + ' · ' + time(item.at)));
        const failed = results.some((item) => item.status === 'rejected');
        return {rows, failed, message: failed ? '일정 또는 신청 마감 일부를 불러오지 못했어요.'
            : rows.length ? '' : '다가오는 일정과 신청 마감이 없어요.'};
    }

    async function loadApplications(options) {
        const page = await api('me/applications', options);
        const rows = entries(page).slice(0, 6).map((item) => row(
            validId(item.id) ? '신청 #' + item.id : '신청 내역', time(item.changedAtUnixSeconds),
            element('span', statuses[item.status] ?? '상태 확인 필요', 'pill')
        ));
        return {rows, message: rows.length ? '' : '제출한 신청이 없어요.'};
    }
})();
