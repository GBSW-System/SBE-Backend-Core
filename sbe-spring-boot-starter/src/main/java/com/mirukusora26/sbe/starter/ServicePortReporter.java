package com.mirukusora26.sbe.starter;

import jakarta.annotation.PreDestroy;
import java.time.Duration;
import java.util.List;
import java.util.UUID;
import java.util.concurrent.Executors;
import java.util.concurrent.ScheduledExecutorService;
import java.util.concurrent.TimeUnit;
import org.slf4j.Logger;
import org.slf4j.LoggerFactory;
import org.springframework.boot.web.server.context.WebServerInitializedEvent;
import org.springframework.context.event.EventListener;
import org.springframework.http.MediaType;
import org.springframework.web.client.RestClientException;

/** 웹 서버가 할당받은 HTTP 포트를 코어에 주기적으로 보고해 현재 인스턴스의 접속 정보를 갱신한다. */
final class ServicePortReporter {
    /** 포트 보고가 거부되거나 통신에 실패했을 때 다음 갱신 시도 전 원인을 분류해 기록한다. */
    private static final Logger log = LoggerFactory.getLogger(ServicePortReporter.class);
    /** 서비스 계정의 인증 헤더를 붙여 임대를 갱신하는 코어 클라이언트다. */
    private final CoreApiClient core;
    /** 같은 서비스에서 여러 프로세스가 실행될 때 각 포트 임대를 구분하는 식별자다. */
    private final String instanceId;
    /** 컨테이너 외부에 공개한 포트다. 생략하면 서블릿 서버가 실제로 할당받은 포트를 보고한다. */
    private final Integer publishedPort;
    /** 이전 보고가 완료된 후부터 다음 갱신을 전송할 때까지의 대기 시간이다. */
    private final Duration reportInterval;
    /** 중복 예약을 확인하고 종료 시점에 작업을 취소할 수 있도록 실행기를 보관한다. */
    private ScheduledExecutorService heartbeat;

    /**
     * 포트 보고에 사용할 인스턴스 식별자와 공개 포트를 검증한다.
     *
     * @param core 서비스 계정으로 코어에 요청하는 클라이언트
     * @param id 코어에 보고할 인스턴스 식별자. 비어 있으면 UUID를 생성한다.
     * @param publishedPort 외부에서 접속할 때 사용할 포트. 생략하면 웹 서버의 포트를 쓴다.
     * @param reportInterval 보고가 끝난 뒤 다음 전송까지 기다리는 시간
     * @throws IllegalArgumentException 식별자 형식이나 공개 포트 범위가 잘못된 경우
     */
    ServicePortReporter(CoreApiClient core, String id, Integer publishedPort, Duration reportInterval) {
        this.core = core;
        this.instanceId = id.isEmpty() ? UUID.randomUUID().toString() : id;
        if (!this.instanceId.matches("[A-Za-z0-9][A-Za-z0-9._-]{0,63}")) {
            throw new IllegalArgumentException("SBE_INSTANCE_ID는 영문 또는 숫자로 시작하는 최대 64자 식별자입니다.");
        }
        if (publishedPort != null && (publishedPort < 1 || publishedPort > 65535)) {
            throw new IllegalArgumentException("SBE_PUBLISHED_HTTP_PORT는 1~65535 사이여야 합니다.");
        }
        this.publishedPort = publishedPort;
        this.reportInterval = reportInterval;
    }

    /**
     * 서비스가 공개하는 포트 한 개를 나타낸다.
     *
     * @param name 포트의 용도를 구분하는 이름
     * @param port 해당 서비스에 접속할 포트 번호
     */
    record Port(String name, int port) {}
    /**
     * 한 인스턴스가 공개한 포트를 코어에 보고하는 요청 본문이다.
     *
     * @param instanceId 보고를 보낸 서비스 인스턴스의 식별자
     * @param ports 해당 인스턴스가 공개하는 포트 목록
     */
    record Report(String instanceId, List<Port> ports) {}

    /**
     * 웹 서버의 포트가 정해지면 첫 보고와 주기적인 후속 보고를 예약한다.
     *
     * @param event 웹 서버의 실제 포트와 컨텍스트를 담은 초기화 이벤트
     */
    @EventListener
    synchronized void started(WebServerInitializedEvent event) {
        // 관리 서버도 초기화 이벤트를 발생시킨다. 실제 서비스 포트만 한 번 보고한다.
        if ("management".equals(event.getApplicationContext().getServerNamespace()) || heartbeat != null) {
            return;
        }
        // 기본값은 바인딩이 끝난 실제 포트이고, 컨테이너 포트를 매핑하면 공개 포트를 지정할 수 있다.
        int port = publishedPort != null ? publishedPort : event.getWebServer().getPort();
        var context = event.getApplicationContext();
        var factory = context.getBean(org.springframework.boot.web.server.AbstractConfigurableWebServerFactory.class);
        String local = org.springframework.boot.web.server.Ssl.isEnabled(factory.getSsl()) ? "https" : "http";
        String protocol = publishedPort == null ? local : context.getEnvironment()
                .getProperty("sbe.core.published-http-protocol", context.getEnvironment().getProperty("SBE_PUBLISHED_HTTP_PROTOCOL", local));
        if (!"http".equals(protocol) && !"https".equals(protocol)) {
            throw new IllegalArgumentException("공개 HTTP 프로토콜은 http 또는 https여야 합니다.");
        }
        var report = new Report(instanceId, List.of(new Port(protocol, port)));
        heartbeat = Executors.newSingleThreadScheduledExecutor(
                Thread.ofPlatform().daemon().name("sbe-port-report").factory());
        // 첫 보고는 즉시 시작하고, 각 보고가 완료된 시점부터 설정한 간격을 적용한다.
        heartbeat.scheduleWithFixedDelay(() -> send(report), 0, reportInterval.toMillis(), TimeUnit.MILLISECONDS);
    }

    /**
     * 현재 인스턴스의 포트를 전송한다. 응답 오류나 통신 오류가 발생하면 다음 보고 주기에 다시 시도한다.
     *
     * @param report 인스턴스 식별자와 공개 포트를 담은 요청 본문
     */
    private void send(Report report) {
        try {
            int status = core.http().put().uri("/service-account/ports")
                    .contentType(MediaType.APPLICATION_JSON).body(report)
                    .exchange((request, response) -> response.getStatusCode().value());
            if (status < 200 || status >= 300) {
                log.warn("코어 포트 보고가 거부됐습니다 (HTTP {}). 다음 주기에 재시도합니다.", status);
            }
        } catch (RestClientException e) {
            if (!Thread.currentThread().isInterrupted()) {
                log.warn("코어 포트 보고에 실패했습니다. 다음 주기에 재시도합니다.");
            }
        }
    }

    /** 애플리케이션이 종료될 때 예약된 포트 보고를 중단한다. */
    @PreDestroy
    synchronized void stop() {
        if (heartbeat != null) {
            heartbeat.shutdownNow();
        }
    }
}
