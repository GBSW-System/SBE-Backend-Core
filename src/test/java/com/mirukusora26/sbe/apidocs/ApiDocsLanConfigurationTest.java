package com.mirukusora26.sbe.apidocs;

import java.net.InetAddress;
import java.nio.file.Files;
import java.nio.file.Path;
import org.apache.coyote.http11.Http11NioProtocol;
import org.junit.jupiter.api.Test;
import org.junit.jupiter.api.io.TempDir;
import org.springframework.boot.tomcat.servlet.TomcatServletWebServerFactory;
import org.springframework.mock.web.MockFilterChain;
import org.springframework.mock.web.MockHttpServletRequest;
import org.springframework.mock.web.MockHttpServletResponse;

import com.mirukusora26.sbe.apidocs.ApiDocsLanConfiguration.LanConnector;
import com.mirukusora26.sbe.apidocs.ApiDocsLanConfiguration.LanSettings;

import static org.assertj.core.api.Assertions.assertThat;
import static org.assertj.core.api.Assertions.assertThatIllegalStateException;

class ApiDocsLanConfigurationTest {
    @TempDir Path pemDir;

    @Test
    void extraConnectorIsDisabledWithoutAnAddress() {
        var settings = LanSettings.from("", "8443", "", "");
        var factory = new TomcatServletWebServerFactory();
        new LanConnector(settings).customize(factory);
        assertThat(factory.getAdditionalConnectors()).isEmpty();
        assertThat(new ApiDocsLanConfiguration().apiDocsLanFilter(settings).isEnabled()).isFalse();
    }

    @Test
    void extraConnectorUsesItsOwnExactAddressAndTls() throws Exception {
        Path certificate = Files.createFile(pemDir.resolve("certificate.pem"));
        Path key = Files.createFile(pemDir.resolve("key.pem"));
        var settings = LanSettings.from("192.168.2.3", "8443", certificate.toString(), key.toString());
        var factory = new TomcatServletWebServerFactory(8080);
        factory.setAddress(InetAddress.ofLiteral("127.0.0.1"));

        new LanConnector(settings).customize(factory);

        assertThat(factory.getAddress().isLoopbackAddress()).isTrue();
        assertThat(factory.getPort()).isEqualTo(8080);
        assertThat(factory.getAdditionalConnectors()).singleElement().satisfies(connector -> {
            assertThat(connector.getScheme()).isEqualTo("https");
            assertThat(connector.getPort()).isEqualTo(8443);
            assertThat(connector.getSecure()).isTrue();
            var protocol = (Http11NioProtocol) connector.getProtocolHandler();
            assertThat(protocol.isSSLEnabled()).isTrue();
            assertThat(protocol.getAddress()).isEqualTo(settings.address());
        });

        factory.setPort(8443);
        assertThatIllegalStateException().isThrownBy(() -> new LanConnector(settings).customize(factory));
        factory.setPort(8080);
        factory.setAddress(InetAddress.ofLiteral("0.0.0.0"));
        assertThatIllegalStateException().isThrownBy(() -> new LanConnector(settings).customize(factory));
    }

    @Test
    void listenAddressMustBePrivateIpv4() {
        for (String address : new String[]{"0.0.0.0", "127.0.0.1", "203.0.113.7", "localhost", "::", "99.99.99"}) {
            assertThatIllegalStateException().isThrownBy(() -> LanSettings.from(address, "8443", "", ""));
        }
    }

    @Test
    void onlyDocsAndLoginCrossTheLanListener() throws Exception {
        var filter = new ApiDocsLanFilter(new LanSettings(InetAddress.ofLiteral("192.168.2.3"), 8443, null, null));
        for (String path : new String[]{
                "/admin/api-docs", "/admin/api-docs/", "/admin/api-docs/catalog", "/admin/api-docs/catalog/sbe",
                "/admin/api-docs/catalog/inventory", "/admin/api-docs/catalog/inventory/status",
                "/admin/api-docs/catalog/inventory/revisions", "/admin/api-docs/catalog/inventory/revisions/1",
                "/admin/api-docs/catalog.js", "/admin/api-docs/catalog.css",
                "/swagger-ui/swagger-ui-bundle.js", "/swagger-ui/swagger-ui.css"
        }) {
            assertFilter(filter, "GET", path, 8443, true, "192.168.2.10", true);
        }
        for (String path : new String[]{"/auth/login", "/auth/logout"}) {
            assertFilter(filter, "POST", path, 8443, true, "192.168.2.10", true);
        }
        for (String path : new String[]{
                "/v3/api-docs", "/swagger-ui/index.html", "/me", "/chat/rooms",
                "/admin/api-docs/catalog/not/a/source", "/admin/api-docs/catalog;param=1",
                "/admin/api-docs/catalog/inventory/revisions/0", "/admin/api-docs/catalog/inventory/status/extra"
        }) {
            assertFilter(filter, "GET", path, 8443, true, "192.168.2.10", false);
        }
        assertFilter(filter, "POST", "/admin/create", 8443, true, "192.168.2.10", false);
        assertFilter(filter, "POST", "/admin/api-docs/catalog", 8443, true, "192.168.2.10", false);
        assertFilter(filter, "POST", "/auth/login", 8443, false, "192.168.2.10", false);
        assertFilter(filter, "GET", "/admin/api-docs", 8443, true, "203.0.113.7", false);
        assertFilter(filter, "GET", "/chat/rooms", 8080, false, "127.0.0.1", true);
    }

    private static void assertFilter(ApiDocsLanFilter filter, String method, String path, int port,
                                     boolean secure, String remote, boolean shouldPass) throws Exception {
        var request = new MockHttpServletRequest(method, "/api/sbe" + path);
        request.setContextPath("/api/sbe");
        request.setLocalPort(port);
        request.setSecure(secure);
        request.setRemoteAddr(remote);
        var response = new MockHttpServletResponse();
        var downstream = new MockFilterChain();

        filter.doFilter(request, response, downstream);

        if (shouldPass) assertThat(downstream.getRequest()).isSameAs(request);
        else {
            assertThat(downstream.getRequest()).isNull();
            assertThat(response.getStatus()).isEqualTo(404);
        }
    }
}
