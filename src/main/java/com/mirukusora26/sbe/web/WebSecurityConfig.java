package com.mirukusora26.sbe.web;

import com.mirukusora26.sbe.academic.AcademicController;
import com.mirukusora26.sbe.academic.AcademicDirectoryController;
import com.mirukusora26.sbe.access.AccountDirectoryController;
import com.mirukusora26.sbe.bridge.SchoolBridgeController;
import com.mirukusora26.sbe.execution.EventExecutionController;
import com.mirukusora26.sbe.operations.OperationsController;
import com.mirukusora26.sbe.operations.ServicePortsController;
import com.mirukusora26.sbe.registry.SchoolServiceController;
import org.springframework.context.annotation.Bean;
import org.springframework.context.annotation.Configuration;
import org.springframework.http.HttpMethod;
import org.springframework.security.config.annotation.web.builders.HttpSecurity;
import org.springframework.security.web.SecurityFilterChain;
import org.springframework.security.web.util.matcher.RequestMatcher;
import org.springframework.security.web.servlet.util.matcher.PathPatternRequestMatcher;
import java.util.Arrays;
import java.util.stream.Stream;

import static org.springframework.security.config.Customizer.withDefaults;

@Configuration
public class WebSecurityConfig {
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
                        AcademicDirectoryController.writeMatchers(),
                        OperationsController.writeMatchers(),
                        SchoolBridgeController.writeMatchers(),
                        ServicePortsController.writeMatchers())
                .flatMap(Arrays::stream).toArray(RequestMatcher[]::new);
        var reads = Stream.of(SchoolServiceController.readMatchers(), AcademicController.readMatchers(),
                        EventExecutionController.readMatchers(),
                        AccountDirectoryController.readMatchers(),
                        AcademicDirectoryController.readMatchers(),
                        OperationsController.readMatchers(),
                        SchoolBridgeController.readMatchers(),
                        ServicePortsController.readMatchers())
                .flatMap(Arrays::stream).toArray(RequestMatcher[]::new);
        return http
                // 로그인은 토큰을 응답 본문에만 발급한다. 이후 API는 Bearer 헤더로 인증한다.
                .csrf(csrf -> csrf.ignoringRequestMatchers(writes))
                .authorizeHttpRequests(auth -> auth
                        .requestMatchers(HttpMethod.GET,
                                "/admin/access/audit",
                                "/services/{id}/configuration",
                                "/services/{id}/configuration/revisions",
                                "/services/{id}/configuration/revisions/{revision}")
                        .permitAll()
                        .requestMatchers(reads)
                        .permitAll()
                        .requestMatchers(writes)
                        .permitAll()
                        .anyRequest().authenticated())
                .formLogin(withDefaults())
                .httpBasic(withDefaults())
                .build();
    }
}
