package com.mirukusora26.sbe.web;

import jakarta.servlet.http.HttpServletRequest;
import org.junit.jupiter.api.Test;
import org.springframework.mock.web.MockHttpServletRequest;
import org.springframework.mock.web.MockHttpServletResponse;
import java.nio.charset.StandardCharsets;
import static org.assertj.core.api.Assertions.assertThat;

class RequestBoundaryFilterTest {
    private final RequestBoundaryFilter filter = new RequestBoundaryFilter();

    private MockHttpServletRequest request(String path, int size, boolean unknown) {
        var req = new MockHttpServletRequest("POST", path) {
            @Override public long getContentLengthLong() { return unknown ? -1 : super.getContentLengthLong(); }
        };
        req.setRemoteAddr("127.0.0.1");
        req.setLocalAddr("127.0.0.1");
        req.addHeader("Authorization", "Bearer fixture");
        req.setContentType("application/json");
        req.setContent(new byte[size]);
        return req;
    }

    @Test void limitsDeclaredAndStreamedBodiesBeforeDispatch() throws Exception {
        for (boolean unknown : new boolean[]{true, false}) {
            var res = new MockHttpServletResponse();
            filter.doFilter(request("/me/preferences", RequestBoundaryFilter.MAX_BODY+1, unknown), res,
                    (req, response) -> { throw new AssertionError("본문 제한 초과 요청이 전달됨"); });
            assertThat(res.getStatus()).isEqualTo(413);
        }
    }

    @Test void forwardsValidBytesAndRejectsMissingCredentialsFirst() throws Exception {
        var req = request("/me/preferences", 0, true);
        byte[] bytes = "{\"name\":\"학교\"}".getBytes(StandardCharsets.UTF_8);
        req.setContent(bytes);
        filter.doFilter(req, new MockHttpServletResponse(), (r, response) ->
                assertThat(r.getInputStream().readAllBytes()).containsExactly(bytes));
        req.removeHeader("Authorization");
        var res = new MockHttpServletResponse();
        filter.doFilter(req, res, (r, response) -> { throw new AssertionError(); });
        assertThat(res.getStatus()).isEqualTo(401);
    }

    @Test void localOnlyPathNeedsLoopbackPeerButNoBearerToken() throws Exception {
        var local = request("/admin/create", 0, false);
        local.removeHeader("Authorization");
        local.setContent("{}".getBytes(StandardCharsets.UTF_8));
        var forwarded = new boolean[1];
        filter.doFilter(local, new MockHttpServletResponse(), (r, response) -> forwarded[0] = true);
        assertThat(forwarded[0]).isTrue();

        var remote = request("/admin/create", 0, false);
        remote.setRemoteAddr("192.0.2.1");
        remote.setSecure(true);
        var res = new MockHttpServletResponse();
        filter.doFilter(remote, res, (r, response) -> { throw new AssertionError("원격 요청이 전달됨"); });
        assertThat(res.getStatus()).isEqualTo(403);
        assertThat(res.getContentAsString()).contains("LOCAL_ONLY");
    }

    @Test void rejectsAmbiguousAuthorizationBeforeDispatchingReads() throws Exception {
        var duplicate = request("/me/notifications", 0, false);
        duplicate.setMethod("GET");
        duplicate.addHeader("Authorization", "Bearer second");
        var combined = request("/me/notifications", 0, false);
        combined.setMethod("GET");
        combined.removeHeader("Authorization");
        combined.addHeader("Authorization", "Bearer first,second");
        for (var invalid : new MockHttpServletRequest[]{duplicate, combined}) {
            var res = new MockHttpServletResponse();
            filter.doFilter(invalid, res, (req, response) -> { throw new AssertionError(); });
            assertThat(res.getStatus()).isEqualTo(401);
            assertThat(res.getHeader("Cache-Control")).isEqualTo("no-store");
        }
    }

    @Test void requiresSingleBearerForDeletionAndAllowsAnAnonymousSwaggerLandingPage() throws Exception {
        var deletion = request("/me/sessions/10", 0, false);
        deletion.setMethod("DELETE");
        filter.doFilter(deletion, new MockHttpServletResponse(),
                (req, response) -> assertThat(req).isSameAs(deletion));
        deletion.removeHeader("Authorization");
        var rejected = new MockHttpServletResponse();
        filter.doFilter(deletion, rejected, (req, response) -> { throw new AssertionError(); });
        assertThat(rejected.getStatus()).isEqualTo(401);

        var docs = request("/admin/api-docs/index.html", 0, false);
        docs.setMethod("GET");
        docs.removeHeader("Authorization");
        filter.doFilter(docs, new MockHttpServletResponse(),
                (req, response) -> assertThat(req).isSameAs(docs));
    }

    @Test void listenersOnNonLoopbackAddressesRequireTls() {
        var factory = org.mockito.Mockito.mock(org.springframework.boot.web.server.AbstractConfigurableWebServerFactory.class);
        var policy = new WebSecurityConfig.GatewayListenerPolicy();
        org.mockito.Mockito.when(factory.getAddress()).thenReturn(java.net.InetAddress.ofLiteral("0.0.0.0"));
        org.assertj.core.api.Assertions.assertThatThrownBy(() -> policy.customize(factory)).isInstanceOf(IllegalStateException.class);
        org.mockito.Mockito.when(factory.getAddress()).thenReturn(java.net.InetAddress.ofLiteral("127.0.0.1"));
        policy.customize(factory);
        var tls = new org.springframework.boot.web.server.Ssl();
        tls.setEnabled(true);
        org.mockito.Mockito.when(factory.getAddress()).thenReturn(java.net.InetAddress.ofLiteral("0.0.0.0"));
        org.mockito.Mockito.when(factory.getSsl()).thenReturn(tls);
        policy.customize(factory);
    }

    @Test void remoteRequestsRequireTlsEvenWithForwardedHeaders() throws Exception {
        var req = request("/auth/login", 0, false);
        req.setRemoteAddr("192.0.2.1");
        req.addHeader("X-Forwarded-Proto","https");
        var res = new MockHttpServletResponse();
        filter.doFilter(req, res, (r,response) -> { throw new AssertionError(); });
        assertThat(res.getStatus()).isEqualTo(403);
        req.setSecure(true);
        filter.doFilter(req, new MockHttpServletResponse(), (r,response) ->
                assertThat(((HttpServletRequest) r).isSecure()).isTrue());
    }
}
