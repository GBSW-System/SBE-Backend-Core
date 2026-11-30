package com.mirukusora26.sbe.cli;

import io.grpc.ManagedChannelBuilder;
import io.grpc.health.v1.HealthCheckRequest;
import io.grpc.health.v1.HealthGrpc;

import java.util.concurrent.TimeUnit;

/** 로컬 Rust gRPC 서버 전체의 준비 상태를 터미널에서 확인한다. */
public class RustHealthClient {
    /**
     * 로컬 서버의 표준 gRPC Health 검사를 실행한다.
     *
     * @throws InterruptedException 채널이 종료되기를 기다리는 동안 현재 스레드가 중단된 경우
     */
    static void main() throws InterruptedException {
        checkHealth();
    }
    
    /**
     * 3초 안에 받은 서버 상태를 표준 출력으로 내보내고 진단 채널을 닫는다.
     *
     * @throws InterruptedException 채널이 종료되기를 기다리는 동안 현재 스레드가 중단된 경우
     */
    public static void checkHealth() throws InterruptedException {
        var channel = ManagedChannelBuilder.forAddress("127.0.0.1", 50051)
                .usePlaintext()
                .build();

        try {
            // 빈 요청의 service 이름은 ""이다.
            // main.rs에서 reporter가 ""에 기록한 서버 전체 상태를 읽는다.
            var response = HealthGrpc.newBlockingStub(channel)
                    .withDeadlineAfter(3, TimeUnit.SECONDS)
                    .check(HealthCheckRequest.getDefaultInstance());

            System.out.println(response.getStatus());
        } finally {
            channel.shutdownNow().awaitTermination(3, TimeUnit.SECONDS);
        }
    }
}
