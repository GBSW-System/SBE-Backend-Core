package com.mirukusora26.sbe.rpc;

import org.junit.jupiter.api.Test;

import static org.junit.jupiter.api.Assertions.*;

/** 게이트웨이가 평문 gRPC 연결을 사용할 수 있는 호스트와 TLS 설정 조건을 검증한다. */
class RegistryGrpcConfigTest {
    /** 로컬 호스트명과 IPv4·IPv6 루프백 주소만 평문 연결 대상으로 인식하는지 확인한다. */
    @Test
    void plaintextDevelopmentConnectionsStayOnLoopback() {
        assertEquals("127.0.0.1", RegistryGrpcConfig.plaintextLoopback("localhost", false, ""));
        assertEquals("127.0.0.2", RegistryGrpcConfig.plaintextLoopback("127.0.0.2", false, ""));
        assertNotNull(RegistryGrpcConfig.plaintextLoopback("::1", false, ""));
    }

    /** 원격 주소이거나 TLS 또는 신뢰할 CA를 지정하면 로컬 주소여도 평문 연결을 선택하지 않는지 확인한다. */
    @Test
    void remoteHostsAndExplicitTrustAlwaysUseTls() {
        for (String host : new String[]{"school.internal", "localhost.example", "10.0.0.8", "0.0.0.0"}) {
            assertNull(RegistryGrpcConfig.plaintextLoopback(host, false, ""));
        }
        assertNull(RegistryGrpcConfig.plaintextLoopback("localhost", true, ""));
        assertNull(RegistryGrpcConfig.plaintextLoopback("127.0.0.1", false, "school-ca.pem"));
    }
}
