package com.mirukusora26.sbe;

import org.springframework.boot.SpringApplication;
import org.springframework.boot.autoconfigure.SpringBootApplication;
import org.springframework.boot.security.autoconfigure.UserDetailsServiceAutoConfiguration;

/** 외부 HTTP 요청을 받아 내부 gRPC로 Rust 코어를 호출하는 Spring Boot 게이트웨이의 진입점이다. */
@SpringBootApplication(exclude = UserDetailsServiceAutoConfiguration.class)
public class SBackEndApplication {

    /**
     * 명령행 인자를 Spring에 전달하고 컨트롤러와 gRPC 채널 빈을 초기화한다.
     *
     * @param args 애플리케이션 실행 인자
     */
    public static void main(String[] args) {
        // Spring과 외부 연결을 초기화하기 전에 배포 JDK의 최소 보안 패치를 확인한다.
        if (Runtime.version().feature() != 25 || Runtime.version().compareToIgnoreOptional(Runtime.Version.parse("25.0.5")) < 0) {
            throw new IllegalStateException("이 서비스에는 JDK 25.0.5 이상의 보안 패치가 필요합니다.");
        }
        SpringApplication.run(SBackEndApplication.class, args);
    }

}
