package com.mirukusora26.sbe.apidocs;

import jakarta.servlet.DispatcherType;
import java.net.Inet4Address;
import java.net.InetAddress;
import java.nio.file.Files;
import java.nio.file.InvalidPathException;
import java.nio.file.Path;
import org.apache.catalina.connector.Connector;
import org.apache.coyote.http11.Http11NioProtocol;
import org.apache.tomcat.util.net.SSLHostConfig;
import org.apache.tomcat.util.net.SSLHostConfigCertificate;
import org.springframework.beans.factory.annotation.Value;
import org.springframework.boot.tomcat.servlet.TomcatServletWebServerFactory;
import org.springframework.boot.web.server.WebServerFactoryCustomizer;
import org.springframework.boot.web.servlet.FilterRegistrationBean;
import org.springframework.context.annotation.Bean;
import org.springframework.context.annotation.Configuration;
import org.springframework.core.Ordered;

/** 관리 문서 페이지에만 연결되는 HTTPS 수신 포트를 선택적으로 연다. */
@Configuration(proxyBeanMethods = false)
class ApiDocsLanConfiguration {
    @Bean
    LanSettings apiDocsLanSettings(
            @Value("${SBE_DOCS_LAN_IP:}") String address,
            @Value("${SBE_DOCS_LAN_PORT:8443}") String port,
            @Value("${SBE_DOCS_LAN_TLS_CERT_FILE:}") String certificate,
            @Value("${SBE_DOCS_LAN_TLS_KEY_FILE:}") String key) {
        return LanSettings.from(address, port, certificate, key);
    }

    @Bean
    LanConnector apiDocsLanConnector(LanSettings settings) {
        return new LanConnector(settings);
    }

    @Bean
    FilterRegistrationBean<ApiDocsLanFilter> apiDocsLanFilter(LanSettings settings) {
        var filter = new FilterRegistrationBean<>(new ApiDocsLanFilter(settings));
        filter.setEnabled(settings.enabled());
        // 인증 뒤의 코어 명세 포워드는 외부에서 직접 받은 요청과 구분한다.
        filter.setDispatcherTypes(DispatcherType.REQUEST);
        filter.setOrder(Ordered.HIGHEST_PRECEDENCE);
        return filter;
    }

    record LanConnector(LanSettings settings) implements
            WebServerFactoryCustomizer<TomcatServletWebServerFactory>, Ordered {
        @Override public int getOrder() { return LOWEST_PRECEDENCE; }

        @Override
        public void customize(TomcatServletWebServerFactory factory) {
            if (!settings.enabled()) return;
            if (factory.getAddress() == null || !factory.getAddress().isLoopbackAddress()
                    || factory.getPort() == settings.port()) {
                throw new IllegalStateException("일반 코어 리스너에는 별도의 루프백 주소와 포트를 사용하세요.");
            }

            var connector = new Connector(Http11NioProtocol.class.getName());
            var protocol = (Http11NioProtocol) connector.getProtocolHandler();
            protocol.setAddress(settings.address());
            protocol.setSSLEnabled(true);
            connector.setScheme("https");
            connector.setSecure(true);
            connector.setPort(settings.port());

            var tls = new SSLHostConfig();
            tls.setProtocols("+TLSv1.2+TLSv1.3");
            var certificate = new SSLHostConfigCertificate(tls, SSLHostConfigCertificate.Type.UNDEFINED);
            certificate.setCertificateFile(settings.certificate().toString());
            certificate.setCertificateKeyFile(settings.key().toString());
            tls.addCertificate(certificate);
            connector.addSslHostConfig(tls);
            factory.addAdditionalConnectors(connector);
        }
    }

    /** 설정에는 호스트 이름이나 와일드카드 대신 해당 장치에 지정된 사설 IPv4를 받는다. */
    record LanSettings(InetAddress address, int port, Path certificate, Path key) {
        static LanSettings from(String ip, String portText, String certificate, String key) {
            if (ip.isBlank()) return new LanSettings(null, 0, null, null);
            InetAddress address = privateIpv4(ip.strip());
            if (address == null) {
                throw new IllegalStateException("SBE_DOCS_LAN_IP에는 장치의 사설 IPv4 주소를 지정하세요.");
            }
            int port;
            try {
                port = Integer.parseInt(portText.strip());
            } catch (NumberFormatException ignored) {
                throw new IllegalStateException("SBE_DOCS_LAN_PORT는 1~65535 사이의 숫자여야 합니다.");
            }
            if (port < 1 || port > 65535) {
                throw new IllegalStateException("SBE_DOCS_LAN_PORT는 1~65535 사이의 숫자여야 합니다.");
            }
            return new LanSettings(address, port,
                    pem(certificate, "SBE_DOCS_LAN_TLS_CERT_FILE"),
                    pem(key, "SBE_DOCS_LAN_TLS_KEY_FILE"));
        }

        static InetAddress privateIpv4(String value) {
            try {
                if (!value.matches("[0-9]+(?:\\.[0-9]+){3}")) return null;
                InetAddress address = InetAddress.ofLiteral(value);
                if (address instanceof Inet4Address && (address.isSiteLocalAddress() || address.isLinkLocalAddress())) {
                    return address;
                }
            } catch (IllegalArgumentException ignored) {
                // 호스트 이름을 해석하지 않는다.
            }
            return null;
        }

        private static Path pem(String raw, String name) {
            try {
                Path path = Path.of(raw);
                if (path.isAbsolute() && Files.isRegularFile(path) && Files.isReadable(path)) return path;
            } catch (InvalidPathException ignored) {
                // 환경변수 값의 원문을 오류 메시지에 포함하지 않는다.
            }
            throw new IllegalStateException(name + "에 읽을 수 있는 PEM 파일의 절대 경로를 지정하세요.");
        }

        boolean enabled() { return address != null; }
    }
}
