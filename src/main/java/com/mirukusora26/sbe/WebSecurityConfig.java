package com.mirukusora26.sbe;

import org.springframework.context.annotation.Bean;
import org.springframework.context.annotation.Configuration;
import org.springframework.http.HttpMethod;
import org.springframework.security.config.annotation.web.builders.HttpSecurity;
import org.springframework.security.web.SecurityFilterChain;
import org.springframework.security.web.servlet.util.matcher.PathPatternRequestMatcher;

import static org.springframework.security.config.Customizer.withDefaults;

@Configuration
public class WebSecurityConfig {
    @Bean
    SecurityFilterChain webSecurity(HttpSecurity http) throws Exception {
        var putConfiguration = PathPatternRequestMatcher.withDefaults()
                .matcher(HttpMethod.PUT, "/services/{id}/configuration");
        var restoreConfiguration = PathPatternRequestMatcher.withDefaults()
                .matcher(HttpMethod.POST, "/services/{id}/configuration/revisions/{revision}/restore");

        return http
                // 두 쓰기 경로는 Authorization 헤더의 Bearer 토큰으로 사용자를 인증한다.
                .csrf(csrf -> csrf.ignoringRequestMatchers(putConfiguration, restoreConfiguration))
                .authorizeHttpRequests(auth -> auth
                        .requestMatchers(HttpMethod.GET,
                                "/services/{id}/configuration",
                                "/services/{id}/configuration/revisions",
                                "/services/{id}/configuration/revisions/{revision}")
                        .permitAll()
                        .requestMatchers(putConfiguration, restoreConfiguration)
                        .permitAll()
                        .anyRequest().authenticated())
                .formLogin(withDefaults())
                .httpBasic(withDefaults())
                .build();
    }
}
