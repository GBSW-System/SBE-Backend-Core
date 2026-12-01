package com.mirukusora26.sbe.starter;

import org.springframework.boot.web.server.AbstractConfigurableWebServerFactory;
import org.springframework.boot.web.server.Ssl;
import org.springframework.boot.web.server.WebServerFactoryCustomizer;
import org.springframework.core.Ordered;
import org.springframework.core.env.Environment;

/** 웹 서버 설정 적용 후, TLS 또는 명시적으로 허용한 루프백 HTTP에서만 위임 토큰을 받는다. */
public final class LoopbackHttpPolicy implements WebServerFactoryCustomizer<AbstractConfigurableWebServerFactory>, Ordered {
    private final Environment environment;

    public LoopbackHttpPolicy(Environment environment) {
        this.environment = environment;
    }

    @Override
    public int getOrder() {
        return Ordered.LOWEST_PRECEDENCE;
    }

    @Override
    public void customize(AbstractConfigurableWebServerFactory factory) {
        if (Ssl.isEnabled(factory.getSsl())) return;
        boolean allow = environment.getProperty("sbe.core.allow-loopback-http", Boolean.class, false);
        if (!allow || factory.getAddress() == null || !factory.getAddress().isLoopbackAddress()) {
            throw new IllegalStateException("HTTPS를 설정하거나 로컬 개발에서는 루프백 및 SBE_ALLOW_LOOPBACK_HTTP를 설정하세요.");
        }
    }
}
