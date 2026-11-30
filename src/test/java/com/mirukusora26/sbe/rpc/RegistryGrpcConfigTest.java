package com.mirukusora26.sbe.rpc;

import org.junit.jupiter.api.Test;

import static org.junit.jupiter.api.Assertions.*;

class RegistryGrpcConfigTest {
    @Test
    void plaintextDevelopmentConnectionsStayOnLoopback() {
        assertEquals("127.0.0.1", RegistryGrpcConfig.plaintextLoopback("localhost", false, ""));
        assertEquals("127.0.0.2", RegistryGrpcConfig.plaintextLoopback("127.0.0.2", false, ""));
        assertNotNull(RegistryGrpcConfig.plaintextLoopback("::1", false, ""));
    }

    @Test
    void remoteHostsAndExplicitTrustAlwaysUseTls() {
        for (String host : new String[]{"school.internal", "localhost.example", "10.0.0.8", "0.0.0.0"}) {
            assertNull(RegistryGrpcConfig.plaintextLoopback(host, false, ""));
        }
        assertNull(RegistryGrpcConfig.plaintextLoopback("localhost", true, ""));
        assertNull(RegistryGrpcConfig.plaintextLoopback("127.0.0.1", false, "school-ca.pem"));
    }
}
