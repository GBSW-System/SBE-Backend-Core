package com.mirukusora26.sbe.starter;

import java.io.IOException;
import java.time.Duration;
import java.util.Optional;
import org.springframework.boot.autoconfigure.AutoConfiguration;
import org.springframework.boot.autoconfigure.condition.ConditionalOnWebApplication;
import org.springframework.boot.context.properties.ConfigurationProperties;
import org.springframework.boot.context.properties.EnableConfigurationProperties;
import org.springframework.boot.env.YamlPropertySourceLoader;
import org.springframework.boot.web.server.WebServerFactoryCustomizer;
import org.springframework.boot.web.server.servlet.ConfigurableServletWebServerFactory;
import org.springframework.context.annotation.Bean;
import org.springframework.context.annotation.Condition;
import org.springframework.context.annotation.ConditionContext;
import org.springframework.context.annotation.Conditional;
import org.springframework.context.annotation.PropertySource;
import org.springframework.core.env.Environment;
import org.springframework.core.io.support.EncodedResource;
import org.springframework.core.io.support.PropertySourceFactory;
import org.springframework.core.type.AnnotatedTypeMetadata;
import org.springframework.util.StringUtils;
import org.springframework.web.client.RestClient;

/** 서블릿 기반 하위 서비스에 공통 API 경로, 코어 연결, 포트 보고와 사용자 위임 확인을 설정한다. */
@AutoConfiguration
@PropertySource(value = "classpath:META-INF/sbe-core-defaults.yaml", factory = SubBackendAutoConfiguration.YamlDefaults.class)
@EnableConfigurationProperties(SubBackendAutoConfiguration.CoreSettings.class)
@ConditionalOnWebApplication(type = ConditionalOnWebApplication.Type.SERVLET)
public final class SubBackendAutoConfiguration {
    /**
     * 서비스 레지스트리에서 사용하는 코드를 서블릿 경로에 연결한다.
     *
     * @param service 현재 애플리케이션의 서비스 코드
     * @return 웹 서버의 컨텍스트 경로를 설정할 사용자 지정 객체
     */
    @Bean
    ApiPrefixCustomizer subBackendApiPrefix(SubBackend service) {
        return new ApiPrefixCustomizer(service);
    }

    /**
     * 서비스 API 접두사를 톰캣 등 서블릿 웹 서버의 컨텍스트 경로로 지정한다.
     *
     * @param service 컨텍스트 경로를 제공하는 하위 서비스
     */
    record ApiPrefixCustomizer(SubBackend service)
            implements WebServerFactoryCustomizer<ConfigurableServletWebServerFactory> {
        /**
         * 웹 서버가 시작하기 전에 해당 서비스의 API 경로를 적용한다.
         *
         * @param factory 경로를 설정할 웹 서버 팩터리
         */
        @Override
        public void customize(ConfigurableServletWebServerFactory factory) {
            factory.setContextPath(service.apiPrefix());
        }
    }

    /** 스타터의 단일 YAML 문서를 스프링 설정 소스로 불러온다. */
    public static final class YamlDefaults implements PropertySourceFactory {
        /**
         * 애플리케이션 설정에서 덮어쓸 수 있는 스타터 기본값을 읽는다.
         *
         * @param name 설정 소스에 지정된 선택적 이름
         * @param resource 기본값을 담은 클래스패스의 YAML 파일
         * @return YAML의 계층 구조를 점으로 구분한 키로 조회할 수 있는 설정 소스
         * @throws IOException 설정 파일을 읽을 수 없는 경우
         */
        @Override
        public org.springframework.core.env.PropertySource<?> createPropertySource(String name, EncodedResource resource)
                throws IOException {
            return new YamlPropertySourceLoader().load(resource.getResource().getDescription(), resource.getResource()).getFirst();
        }
    }

    /**
     * 외부 설정에서 코어 접속, 위임 확인, 포트 보고에 사용할 값을 읽는다.
     *
     * @param baseUrl 코어의 기본 주소
     * @param serviceId 위임 확인 응답과 대조할 서비스 식별자
     * @param instanceId 포트 보고의 인스턴스 식별자. 비어 있으면 자동 생성한다.
     * @param publishedHttpPort 외부에 공개된 포트. 생략하면 실제 웹 서버 포트를 보고한다.
     * @param connectTimeout 코어와 연결할 때 기다리는 최대 시간
     * @param readTimeout 연결 후 응답을 기다리는 최대 시간
     * @param reportInterval 포트 보고를 마치고 다음 보고까지 기다리는 시간
     */
    @ConfigurationProperties("sbe.core")
    record CoreSettings(String baseUrl, long serviceId, String instanceId, Integer publishedHttpPort,
                        Duration connectTimeout, Duration readTimeout, Duration reportInterval) {
        /** 통신 및 예약 실행기가 사용할 시간은 1ms 이상이어야 하고, 다음 포트 보고 주기는 코어의 90초 만료 시간보다 짧아야 한다. */
        CoreSettings {
            for (Duration duration : new Duration[]{connectTimeout, readTimeout, reportInterval}) {
                if (duration == null || duration.compareTo(Duration.ofMillis(1)) < 0) {
                    throw new IllegalArgumentException("코어 연결·응답 제한 시간과 포트 보고 주기는 각각 1ms 이상이어야 합니다.");
                }
            }
            if (reportInterval.compareTo(Duration.ofSeconds(90)) >= 0) {
                throw new IllegalArgumentException("포트 보고 주기는 코어의 포트 만료 시간인 90초보다 짧아야 합니다.");
            }
        }
    }

    /** 서비스 계정 토큰의 유무로 코어 연결과 포트 보고를 함께 활성화한다. */
    static final class ConfiguredServiceToken implements Condition {
        /**
         * 비어 있거나 이전 설정 방식에서 비활성화를 뜻하는 토큰이면 독립 실행 모드를 유지한다.
         *
         * @param context 설정이 등록된 스프링 컨텍스트
         * @param metadata 조건이 적용된 빈의 선언 정보
         * @return 서비스 계정으로 코어에 접속할 수 있도록 설정했으면 true
         */
        @Override
        public boolean matches(ConditionContext context, AnnotatedTypeMetadata metadata) {
            String token = context.getEnvironment().getProperty("sbe.core.service-token");
            return StringUtils.hasText(token) && !"false".equalsIgnoreCase(token);
        }
    }

    /**
     * 코어 주소, 서비스 계정 토큰 및 제한 시간이 적용된 전용 클라이언트를 만든다.
     *
     * @param builder HTTP 클라이언트를 구성할 스프링 빌더
     * @param settings 코어 접속 설정
     * @param environment 서비스 계정 토큰을 문자열로 읽어 올 환경
     * @return 코어 전용 HTTP 클라이언트
     */
    @Bean
    @Conditional(ConfiguredServiceToken.class)
    CoreApiClient subBackendCoreClient(RestClient.Builder builder, CoreSettings settings, Environment environment) {
        // 토큰은 표현식으로 평가하지 않고 읽는다. 설정 레코드의 문자열 출력에도 포함되지 않는다.
        String token = environment.getRequiredProperty("sbe.core.service-token");
        return new CoreApiClient(builder, settings.baseUrl(), token, settings.connectTimeout(), settings.readTimeout(),
                environment.getProperty("sbe.core.allow-loopback-http", Boolean.class, false));
    }

    /**
     * 코어가 확인할 수 있도록 인스턴스의 실제 포트 또는 공개 포트를 주기적으로 보고한다.
     *
     * @param client 코어 전용 HTTP 클라이언트
     * @param settings 인스턴스 식별자, 공개 포트와 보고 주기
     * @return 웹 서버 초기화 이벤트를 받을 포트 보고기
     */
    @Bean
    @Conditional(ConfiguredServiceToken.class)
    ServicePortReporter subBackendPortReporter(CoreApiClient client, CoreSettings settings) {
        return new ServicePortReporter(client, settings.instanceId(), settings.publishedHttpPort(), settings.reportInterval());
    }

    /**
     * 코어에서 확인한 위임 대상 서비스와 로컬 서비스 식별자를 대조할 클라이언트를 만든다.
     *
     * @param core 서비스 계정이 설정됐을 때 사용할 코어 연결
     * @param settings 위임 대상 서비스 식별자를 제공하는 설정
     * @return 사용자 권한을 확인할 클라이언트
     */
    @Bean
    CoreDelegationClient subBackendDelegations(Optional<CoreApiClient> core, CoreSettings settings) {
        return new CoreDelegationClient(core, settings.serviceId());
    }

    /** 사용자 위임 범위 안에서 공용 AI API를 호출할 클라이언트를 만든다. */
    @Bean
    CoreAiClient subBackendAi(Optional<CoreApiClient> core) {
        return new CoreAiClient(core);
    }

    /** 서비스 계정으로 공용 알림을 보낼 클라이언트를 만든다. */
    @Bean
    CoreNotificationsClient subBackendNotifications(Optional<CoreApiClient> core) {
        return new CoreNotificationsClient(core);
    }

    /** 승인된 학급 일정을 코어에 등록하고 조회할 클라이언트를 만든다. */
    @Bean
    CoreCalendarClient subBackendCalendar(Optional<CoreApiClient> core) {
        return new CoreCalendarClient(core);
    }

    /** 서비스 계정으로 작업을 예약하고 전달받을 클라이언트를 만든다. */
    @Bean
    @Conditional(ConfiguredServiceToken.class)
    CoreJobsClient subBackendJobs(CoreApiClient core) {
        return new CoreJobsClient(core);
    }
}
