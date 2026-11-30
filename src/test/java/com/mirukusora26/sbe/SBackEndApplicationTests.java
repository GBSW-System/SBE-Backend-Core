package com.mirukusora26.sbe;

import org.junit.jupiter.api.Test;
import org.springframework.boot.test.context.SpringBootTest;

/** 테스트용 게이트웨이 토큰으로 Spring 애플리케이션 컨텍스트 전체를 구성한다. */
@SpringBootTest(properties = "SBE_GATEWAY_TOKEN=test-gateway")
class SBackEndApplicationTests {

    /** 필수 빈이나 설정이 누락되면 테스트 메서드에 도달하기 전에 컨텍스트 초기화가 실패한다. */
    @Test
    void contextLoads() {
    }

}
