(function () {
    'use strict';

    const core = new URL('../../', document.currentScript.src);
    const catalogPath = 'admin/api-docs/catalog';
    const SERVICE_CODE = /^[a-z][a-z0-9_-]{0,63}$/;
    const el = (id) => document.getElementById(id);
    const loginPanel = el('login');
    const form = el('login-form');
    const loginButton = el('login-button');
    const loginStatus = el('login-status');
    const logoutButton = el('logout');
    const catalogPanel = el('catalog');
    const catalogStatus = el('catalog-status');
    const serviceMenu = el('services');
    const specification = el('specification');
    const swaggerView = el('swagger-view');

    let session = '';
    let loginRequest = null;
    let activeRequest = null;
    let currentSource = null;
    let currentSpec = null;

    class HttpError extends Error {
        constructor(status) {
            super('Request failed');
            this.status = status;
        }
    }

    async function api(path, {method = 'GET', body, token, signal} = {}) {
        const headers = new Headers({Accept: 'application/json'});
        if (token) headers.set('Authorization', 'Bearer ' + token);
        if (body) headers.set('Content-Type', 'application/json');
        const result = await fetch(new URL(path, core), {
            method, headers, body: body ? JSON.stringify(body) : undefined,
            signal, cache: 'no-store', credentials: 'omit', redirect: 'error'
        });
        if (!result.ok) throw new HttpError(result.status);
        return result.status === 204 ? null : result.json();
    }

    function node(tag, text, css) {
        const item = document.createElement(tag);
        if (text) item.textContent = text;
        if (css) item.className = css;
        return item;
    }

    function status(target, message, error = false) {
        target.textContent = message;
        target.classList.toggle('error', error);
    }

    function isRecord(value) {
        return value !== null && typeof value === 'object' && !Array.isArray(value);
    }

    function text(value) {
        return typeof value === 'string' ? value : '';
    }

    function revoke(token) {
        if (token) void api('auth/logout', {method: 'POST', token}).catch(() => {});
    }

    function clearSpecification() {
        currentSpec = null;
        currentSource = null;
        swaggerView.replaceChildren();
        el('security-schemes').open = false;
        el('security-schemes').hidden = true;
        el('security-details').textContent = '';
        el('spec-label').textContent = '';
        specification.hidden = true;
    }

    function showLogin(message, error = false, focus = true) {
        if (activeRequest) activeRequest.abort();
        activeRequest = null;
        session = '';
        clearSpecification();
        serviceMenu.replaceChildren();
        status(catalogStatus, '');
        status(loginStatus, message, error);
        catalogPanel.hidden = true;
        logoutButton.hidden = true;
        loginPanel.hidden = false;
        form.reset();
        if (focus) el('login-id').focus();
    }

    form.addEventListener('submit', async (event) => {
        event.preventDefault();
        if (loginRequest) return;
        const request = new AbortController();
        loginRequest = request;
        loginButton.disabled = true;
        status(loginStatus, '로그인 중입니다.');
        const loginId = el('login-id').value;
        const password = el('password').value;
        el('password').value = '';
        let issued = '';
        try {
            const grant = await api('auth/login', {
                method: 'POST', body: {loginId, password}, signal: request.signal
            });
            issued = text(grant?.accessToken);
            if (!issued) throw new Error('Credentials response is missing');
            const catalog = await api(catalogPath, {token: issued, signal: request.signal});
            if (loginRequest !== request) {
                revoke(issued);
                return;
            }
            if (!Array.isArray(catalog?.sources)) throw new Error('Catalog response is missing');
            session = issued;
            form.reset();
            showCatalog(catalog.sources);
        } catch (problem) {
            revoke(issued);
            if (loginRequest !== request || problem.name === 'AbortError') return;
            if (problem.status === 403) {
                showLogin('API 문서를 보려면 코어 운영 권한이 필요합니다.', true);
            } else if (problem.status === 401) {
                showLogin('로그인 정보를 확인해 주세요.', true);
            } else if (problem.status === 429) {
                showLogin('요청이 너무 많습니다. 잠시 후 다시 시도하세요.', true);
            } else {
                showLogin('로그인 또는 문서 목록 요청에 실패했습니다. 잠시 후 다시 시도하세요.', true);
            }
        } finally {
            if (loginRequest === request) {
                loginRequest = null;
                loginButton.disabled = false;
            }
        }
    });

    logoutButton.addEventListener('click', () => {
        const token = session;
        showLogin('로그아웃했습니다.');
        revoke(token);
    });

    window.addEventListener('pagehide', () => {
        // 브라우저가 이 페이지를 뒤로 가기 캐시에 보관하더라도 문서와 토큰을 지운다.
        if (loginRequest) loginRequest.abort();
        loginRequest = null;
        loginButton.disabled = false;
        showLogin('', false, false);
    });

    function showCatalog(sources) {
        loginPanel.hidden = true;
        logoutButton.hidden = false;
        catalogPanel.hidden = false;
        serviceMenu.replaceChildren();
        let first = null;
        for (const source of sources) {
            const code = text(source?.code);
            if (!SERVICE_CODE.test(code)) continue;
            const button = node('button', text(source.name) || code);
            button.type = 'button';
            button.addEventListener('click', () => void loadSpec(code, button));
            serviceMenu.append(button);
            if (!first) first = [code, button];
        }
        el('catalog-title').focus();
        if (first) void loadSpec(...first);
        else status(catalogStatus, '등록된 API 문서가 없습니다.');
    }

    async function loadSpec(code, button) {
        if (!session) return;
        if (activeRequest) activeRequest.abort();
        const request = new AbortController();
        activeRequest = request;
        const token = session;
        for (const item of serviceMenu.children) item.removeAttribute('aria-current');
        button.setAttribute('aria-current', 'true');
        clearSpecification();
        status(catalogStatus, 'API 문서를 불러오는 중입니다.');

        try {
            const spec = await api(catalogPath + '/' + encodeURIComponent(code), {
                token, signal: request.signal
            });
            if (session !== token || activeRequest !== request) return;
            if (!isRecord(spec?.paths)) throw new Error('OpenAPI paths are missing');
            renderSpec(code, spec);
            status(catalogStatus, '');
        } catch (problem) {
            if (session !== token || activeRequest !== request || problem.name === 'AbortError') return;
            if (problem.status === 401 || problem.status === 403) {
                showLogin('세션이 만료되었거나 운영 권한이 변경됐습니다. 다시 로그인하세요.', true);
                revoke(token);
            } else if (problem.status === 404) {
                status(catalogStatus, '등록된 API 명세를 찾을 수 없습니다.', true);
            } else {
                status(catalogStatus, '서비스에 연결할 수 없거나 API 명세를 읽지 못했습니다.', true);
            }
        }
    }

    function displaySpec(spec) {
        // 뷰어에서 문서 내부의 참조만 해석한다. 내려받는 JSON에는 원본 참조를 유지한다.
        return JSON.parse(JSON.stringify(spec, (key, value) => {
            if (key === '$ref' || key === '$dynamicRef' || key === 'operationRef') {
                return typeof value === 'string' && value.startsWith('#/') ? value : undefined;
            }
            return key === 'externalValue' ? undefined : value;
        }));
    }

    function renderSpec(code, spec) {
        if (typeof window.SwaggerUIBundle !== 'function') throw new Error('Swagger UI assets are missing');

        const container = node('div');
        swaggerView.replaceChildren(container);
        window.SwaggerUIBundle({
            domNode: container,
            spec: displaySpec(spec),
            layout: 'BaseLayout',
            docExpansion: 'list',
            filter: true,
            defaultModelRendering: 'example',
            defaultModelExpandDepth: 2,
            defaultModelsExpandDepth: 1,
            displayOperationId: true,
            queryConfigEnabled: false,
            validatorUrl: null,
            supportedSubmitMethods: [],
            persistAuthorization: false,
            requestInterceptor: () => Promise.reject(new Error('Network requests are disabled in the API catalog')),
            plugins: [(system) => ({
                wrapComponents: {
                    authorizeBtn: () => () => null,
                    authorizeOperationBtn: () => function readOnlyAuthorization() {
                        return system.React.createElement('span', {
                            className: 'auth-marker', title: '인증 필요'
                        }, '인증');
                    }
                }
            })]
        });

        const schemes = spec.components?.securitySchemes;
        if (isRecord(schemes) && Object.keys(schemes).length) {
            el('security-schemes').hidden = false;
            el('security-details').textContent = JSON.stringify(schemes, null, 2);
        }
        currentSource = code;
        currentSpec = spec;
        el('spec-label').textContent = code + ' · 읽기 전용';
        specification.hidden = false;
    }

    swaggerView.addEventListener('click', (event) => {
        const link = event.target instanceof Element && event.target.closest('a[href]');
        if (link && !link.getAttribute('href').startsWith('#')) event.preventDefault();
    });
    el('download').addEventListener('click', () => {
        if (!currentSpec || !currentSource || !session) return;
        const url = URL.createObjectURL(new Blob([JSON.stringify(currentSpec, null, 2)], {
            type: 'application/json'
        }));
        const link = node('a');
        link.href = url;
        link.download = currentSource + '-openapi.json';
        link.click();
        window.setTimeout(() => URL.revokeObjectURL(url), 1000);
    });
    loginButton.disabled = false;
}());
