package com.mirukusora26.sbe.starter;

import java.net.InetAddress;
import org.junit.jupiter.api.Test;
import org.springframework.boot.web.server.AbstractConfigurableWebServerFactory;
import org.springframework.boot.web.server.Ssl;
import org.springframework.mock.env.MockEnvironment;
import static org.assertj.core.api.Assertions.*;
import static org.mockito.Mockito.*;

class LoopbackHttpPolicyTests {
    @Test
    void tlsAndExplicitLoopbackAreAllowed() {
        var environment = new MockEnvironment();
        var policy = new LoopbackHttpPolicy(environment);
        var factory = mock(AbstractConfigurableWebServerFactory.class);
        when(factory.getAddress()).thenReturn(InetAddress.ofLiteral("127.0.0.1"));
        assertThatThrownBy(() -> policy.customize(factory)).isInstanceOf(IllegalStateException.class);
        environment.setProperty("sbe.core.allow-loopback-http", "true");
        assertThatCode(() -> policy.customize(factory)).doesNotThrowAnyException();
        when(factory.getAddress()).thenReturn(InetAddress.ofLiteral("0.0.0.0"));
        assertThatThrownBy(() -> policy.customize(factory)).isInstanceOf(IllegalStateException.class);
        var ssl = new Ssl();
        ssl.setEnabled(true);
        when(factory.getSsl()).thenReturn(ssl);
        assertThatCode(() -> policy.customize(factory)).doesNotThrowAnyException();
    }
}
