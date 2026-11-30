package com.mirukusora26.sbe;

import org.springframework.boot.SpringApplication;
import org.springframework.boot.autoconfigure.SpringBootApplication;

/** 외부 HTTP 요청을 받아 내부 gRPC로 Rust 코어를 호출하는 Spring Boot 게이트웨이의 진입점이다. */
@SpringBootApplication
public class SBackEndApplication {

    /**
     * 명령행 인자를 Spring에 전달하고 컨트롤러와 gRPC 채널 빈을 초기화한다.
     *
     * @param args 애플리케이션 실행 인자
     */
    public static void main(String[] args) {
        SpringApplication.run(SBackEndApplication.class, args);
    }

}
