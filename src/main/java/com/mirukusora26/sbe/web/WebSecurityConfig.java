package com.mirukusora26.sbe.web;

import com.mirukusora26.sbe.academic.AcademicController;
import com.mirukusora26.sbe.academic.AcademicDirectoryController;
import com.mirukusora26.sbe.apidocs.AdminApiDocsController;
import com.mirukusora26.sbe.access.AccountDirectoryController;
import com.mirukusora26.sbe.access.BootstrapAccountController;
import com.mirukusora26.sbe.bridge.DirectoryController;
import com.mirukusora26.sbe.bridge.SchoolBridgeController;
import com.mirukusora26.sbe.chat.ChatController;
import com.mirukusora26.sbe.communications.CommunicationsController;
import com.mirukusora26.sbe.execution.EventExecutionController;
import com.mirukusora26.sbe.operations.OperationsController;
import com.mirukusora26.sbe.operations.ServicePortsController;
import com.mirukusora26.sbe.registry.SchoolServiceController;
import com.mirukusora26.sbe.workflows.WorkflowController;
import org.springframework.context.annotation.Bean;
import org.springframework.context.annotation.Configuration;
import org.springframework.http.HttpMethod;
import org.springframework.security.config.annotation.web.builders.HttpSecurity;
import org.springframework.security.web.SecurityFilterChain;
import org.springframework.security.web.util.matcher.RequestMatcher;
import org.springframework.security.web.servlet.util.matcher.PathPatternRequestMatcher;
import org.springframework.boot.web.server.AbstractConfigurableWebServerFactory;
import org.springframework.boot.web.server.WebServerFactoryCustomizer;
import org.springframework.boot.web.server.Ssl;
import org.springframework.core.Ordered;
import java.util.Arrays;
import java.util.stream.Stream;

import org.springframework.security.config.http.SessionCreationPolicy;

/** 공개 HTTP 경로가 Rust에서 자격 증명을 검사받도록 Spring Security 경로 규칙을 구성한다. */
@Configuration
public class WebSecurityConfig {
    /** 원격 수신 주소에 평문 리스너가 열리면 자격을 보내기 전에 연결 자체를 차단한다. */
    @Bean
    GatewayListenerPolicy gatewayListenerPolicy() { return new GatewayListenerPolicy(); }

    static final class GatewayListenerPolicy implements
            WebServerFactoryCustomizer<AbstractConfigurableWebServerFactory>,
            Ordered {
        @Override public int getOrder() { return LOWEST_PRECEDENCE; }

        @Override public void customize(AbstractConfigurableWebServerFactory factory) {
            if (!Ssl.isEnabled(factory.getSsl())
                    && (factory.getAddress() == null || !factory.getAddress().isLoopbackAddress())) {
                throw new IllegalStateException("외부 수신 주소에는 HTTPS 인증서가 필요합니다.");
            }
        }
    }

    /**
     * 등록된 API의 메서드와 경로를 조합하고 지정된 변경 요청만 CSRF 검사에서 제외한다.
     *
     * @param http HTTP 보안 필터를 구성하는 빌더
     * @return 게이트웨이에 적용할 Spring Security 필터 체인
     * @throws Exception Spring Security 필터 체인을 구성할 수 없는 경우
     */
    @Bean
    SecurityFilterChain webSecurity(HttpSecurity http) throws Exception {
        var paths = PathPatternRequestMatcher.withDefaults();
        String role = "/admin/users/{userId}/roles/{roleId}";
        String permission = "/admin/users/{userId}/permissions/{permissionId}";
        var apiWrites = new RequestMatcher[] {
                paths.matcher(HttpMethod.PUT, "/services/{id}/configuration"),
                paths.matcher(HttpMethod.POST, "/services/{id}/configuration/revisions/{revision}/restore"),
                paths.matcher(HttpMethod.POST, "/auth/login"),
                paths.matcher(HttpMethod.POST, "/auth/logout"),
                paths.matcher(HttpMethod.PUT, role), paths.matcher(HttpMethod.DELETE, role),
                paths.matcher(HttpMethod.PUT, permission), paths.matcher(HttpMethod.DELETE, permission)
        };

        var writes = Stream.of(apiWrites, SchoolServiceController.writeMatchers(),
                        AcademicController.writeMatchers(), EventExecutionController.writeMatchers(),
                        AccountDirectoryController.writeMatchers(),
                        BootstrapAccountController.writeMatchers(),
                        AcademicDirectoryController.writeMatchers(),
                        OperationsController.writeMatchers(),
                        SchoolBridgeController.writeMatchers(),
                        DirectoryController.writeMatchers(),
                        ChatController.writeMatchers(),
                        CommunicationsController.writeMatchers(),
                        WorkflowController.writeMatchers(),
                        ServicePortsController.writeMatchers())
                .flatMap(Arrays::stream).toArray(RequestMatcher[]::new);
        var reads = Stream.of(SchoolServiceController.readMatchers(), AcademicController.readMatchers(),
                        EventExecutionController.readMatchers(),
                        AccountDirectoryController.readMatchers(),
                        AcademicDirectoryController.readMatchers(),
                        OperationsController.readMatchers(),
                        SchoolBridgeController.readMatchers(),
                        ChatController.readMatchers(),
                        CommunicationsController.readMatchers(),
                        WorkflowController.readMatchers(),
                        AdminApiDocsController.readMatchers(),
                        ServicePortsController.readMatchers())
                .flatMap(Arrays::stream).toArray(RequestMatcher[]::new);
        return http
                // 로그인은 토큰을 응답 본문에만 발급한다. 이후 API는 Bearer 헤더로 인증한다.
                .csrf(csrf -> csrf.ignoringRequestMatchers(writes))
                .authorizeHttpRequests(auth -> auth
                        .requestMatchers(HttpMethod.GET, "/swagger-ui.html", "/swagger-ui/**", "/v3/api-docs/**")
                        .permitAll()
                        .requestMatchers(HttpMethod.GET,
                                "/admin/access/audit",
                                "/student/index.html", "/student/home.css", "/student/home.js",
                                "/services/{id}/configuration",
                                "/services/{id}/configuration/revisions",
                                "/services/{id}/configuration/revisions/{revision}")
                        .permitAll()
                        .requestMatchers(reads)
                        .permitAll()
                        .requestMatchers(writes)
                        .permitAll()
                        .anyRequest().denyAll())
                .sessionManagement(sessions -> sessions.sessionCreationPolicy(SessionCreationPolicy.STATELESS))
                .exceptionHandling(errors -> errors.authenticationEntryPoint((request,response,error) -> {
                    response.setStatus(401);
                    response.setHeader("WWW-Authenticate","Bearer");
                }))
                .build();
    }
}
