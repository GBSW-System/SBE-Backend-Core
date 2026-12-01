package com.mirukusora26.sbe.access;

import com.mirukusora26.sbe.web.WebSecurityConfig;
import com.mirukusora26.sbe.grpc.security.v1.AccessAuditEntry;
import com.mirukusora26.sbe.grpc.security.v1.ListAccessAuditResponse;
import com.mirukusora26.sbe.grpc.security.v1.LoginResponse;
import io.grpc.Status;
import org.junit.jupiter.api.Test;
import org.junit.jupiter.params.ParameterizedTest;
import org.junit.jupiter.params.provider.CsvSource;
import org.junit.jupiter.params.provider.ValueSource;
import org.springframework.beans.factory.annotation.Autowired;
import org.springframework.boot.webmvc.test.autoconfigure.WebMvcTest;
import org.springframework.context.annotation.Import;
import org.springframework.http.HttpHeaders;
import org.springframework.http.MediaType;
import org.springframework.test.context.bean.override.mockito.MockitoBean;
import org.springframework.test.web.servlet.MockMvc;

import static com.mirukusora26.sbe.grpc.security.v1.PermissionOverride.*;
import static org.hamcrest.Matchers.containsString;
import static org.hamcrest.Matchers.not;
import static org.mockito.Mockito.*;
import static org.springframework.test.web.servlet.request.MockMvcRequestBuilders.*;
import static org.springframework.test.web.servlet.result.MockMvcResultMatchers.*;

/** 로그인 자격 증명의 처리, 역할·권한 변경, 감사 로그 조회가 보안 필터와 함께 동작하는지 검증한다. */
@WebMvcTest(SecurityController.class)
@Import(WebSecurityConfig.class)
class SecurityControllerTest {
    /** 인증이 필요한 요청과 RPC 대역의 인자를 일치시키는 테스트용 Bearer 헤더다. */
    private static final String BEARER = "Bearer example-session";
    /** 사용자 12와 역할 7의 부여·회수 경로다. */
    private static final String ROLE = "/admin/users/12/roles/7";
    /** 사용자 12의 권한 4에 대한 재정의 경로다. */
    private static final String PERMISSION = "/admin/users/12/permissions/4";

    /** 서블릿 컨테이너 없이 보안 필터와 컨트롤러에 HTTP 요청을 전달한다. */
    @Autowired private MockMvc mvc;
    /** 인증·권한 RPC의 응답과 오류를 재현하고 전달된 요청을 확인하는 대역이다. */
    @MockitoBean private SecurityClient client;

    /**
     * 비밀번호 앞뒤 공백을 보존한 채 인증하고 새 세션 토큰을 캐싱 금지 응답에 담는지 확인한다.
     *
     * @throws Exception 테스트 요청을 MVC 필터와 컨트롤러에서 처리하는 중 예외가 발생한 경우
     */
    @Test
    void loginReturnsUncachedSessionAndKeepsPasswordWhitespace() throws Exception {
        when(client.login("student", " pass ", "127.0.0.1")).thenReturn(LoginResponse.newBuilder()
                .setAccessToken("new-session").setExpiresAtUnixSeconds(16000).build());
        mvc.perform(post("/auth/login").contentType(MediaType.APPLICATION_JSON)
                        .content("{\"loginId\":\"student\",\"password\":\" pass \"}"))
                .andExpect(status().isOk())
                .andExpect(header().string(HttpHeaders.CACHE_CONTROL, containsString("no-store")))
                .andExpect(jsonPath("$.accessToken").value("new-session"))
                .andExpect(jsonPath("$.expiresAtUnixSeconds").value(16000))
                .andExpect(jsonPath("$.password").doesNotExist());
    }

    /**
     * 잘못된 로그인 JSON을 인증 요청으로 전달하지 않고 오류 본문에서도 원본 비밀번호를 제외하는지 확인한다.
     *
     * @throws Exception 테스트 요청을 MVC 필터와 컨트롤러에서 처리하는 중 예외가 발생한 경우
     */
    @Test
    void brokenLoginDoesNotExposeRawCredentials() throws Exception {
        mvc.perform(post("/auth/login").contentType(MediaType.APPLICATION_JSON)
                        .content("{\"loginId\":\"student\",\"password\":bare-password}"))
                .andExpect(status().isBadRequest())
                .andExpect(jsonPath("$.code").value("INVALID_REQUEST_BODY"))
                .andExpect(content().string(not(containsString("bare-password"))));
        verifyNoInteractions(client);
    }

    /**
     * 로그인 ID와 비밀번호에 필수 문자열이 빠지면 인증 RPC 전에 HTTP 400을 반환하는지 확인한다.
     *
     * @param body 유효성 검사를 거쳐야 하는 테스트 JSON 본문
     * @throws Exception 테스트 요청을 MVC 필터와 컨트롤러에서 처리하는 중 예외가 발생한 경우
     */
    @ParameterizedTest
    @ValueSource(strings = {"{}", "{\"loginId\":12,\"password\":\"x\"}", "{\"loginId\":\"u\",\"password\":0}"})
    void requiresTextCredentials(String body) throws Exception {
        mvc.perform(post("/auth/login").contentType(MediaType.APPLICATION_JSON).content(body))
                .andExpect(status().isBadRequest()).andExpect(jsonPath("$.code").value("INVALID_ARGUMENT"));
        verifyNoInteractions(client);
    }

    /**
     * 로그인 본문이 크기 제한을 넘으면 인증 RPC 호출 전에 HTTP 413으로 응답하는지 확인한다.
     *
     * @throws Exception 테스트 요청을 MVC 필터와 컨트롤러에서 처리하는 중 예외가 발생한 경우
     */
    @Test
    void refusesOversizedLoginBeforeRpc() throws Exception {
        mvc.perform(post("/auth/login").contentType(MediaType.APPLICATION_JSON).content(" ".repeat(16385)))
                .andExpect(status().is(413));
        verifyNoInteractions(client);
    }

    /**
     * 인증 실패와 자원 소진을 공개 오류 코드로 매핑하고 코어의 오류 설명을 응답에서 제외하는지 확인한다.
     *
     * @param code Rust 스텁이 반환할 gRPC 상태 코드
     * @param statusCode 클라이언트가 받아야 할 HTTP 상태 코드
     * @param apiCode 오류 응답 본문에서 기대하는 공개 API 코드
     * @throws Exception 테스트 요청을 MVC 필터와 컨트롤러에서 처리하는 중 예외가 발생한 경우
     */
    @ParameterizedTest
    @CsvSource({"UNAUTHENTICATED,401,AUTHENTICATION_REQUIRED", "RESOURCE_EXHAUSTED,429,RESOURCE_EXHAUSTED"})
    void loginMapsRustFailureWithoutUpstreamDetails(Status.Code code, int statusCode, String apiCode) throws Exception {
        when(client.login("someone", "pass", "127.0.0.1")).thenThrow(Status.fromCode(code)
                .withDescription("internal credential detail").asRuntimeException());
        mvc.perform(post("/auth/login").contentType(MediaType.APPLICATION_JSON)
                        .content("{\"loginId\":\"someone\",\"password\":\"pass\"}"))
                .andExpect(status().is(statusCode)).andExpect(jsonPath("$.code").value(apiCode))
                .andExpect(content().string(not(containsString("credential detail"))));
    }

    /**
     * 로그아웃 시 호출자가 보낸 세션 토큰을 그대로 폐기 요청에 전달하는지 확인한다.
     *
     * @throws Exception 테스트 요청을 MVC 필터와 컨트롤러에서 처리하는 중 예외가 발생한 경우
     */
    @Test
    void logsOutPresentedBearer() throws Exception {
        mvc.perform(post("/auth/logout").header(HttpHeaders.AUTHORIZATION, BEARER))
                .andExpect(status().isNoContent());
        verify(client).logout(BEARER);
    }

    /**
     * 같은 사용자·역할 경로의 부여와 회수가 서로 다른 역할 변경 요청으로 전달되는지 확인한다.
     *
     * @throws Exception 테스트 요청을 MVC 필터와 컨트롤러에서 처리하는 중 예외가 발생한 경우
     */
    @Test
    void assignsAndRemovesRole() throws Exception {
        mvc.perform(put(ROLE).header(HttpHeaders.AUTHORIZATION, BEARER)).andExpect(status().isNoContent());
        mvc.perform(delete(ROLE).header(HttpHeaders.AUTHORIZATION, BEARER)).andExpect(status().isNoContent());
        verify(client).setRole(12, 7, true, null, BEARER);
        verify(client).setRole(12, 7, false, null, BEARER);
    }

    /**
     * 권한 부족과 대상 계정·권한 상태 오류를 지정한 HTTP 상태와 공개 오류 코드로 변환하는지 확인한다.
     *
     * @param code Rust 스텁이 반환할 gRPC 상태 코드
     * @param statusCode 클라이언트가 받아야 할 HTTP 상태 코드
     * @param apiCode 오류 응답 본문에서 기대하는 공개 API 코드
     * @throws Exception 테스트 요청을 MVC 필터와 컨트롤러에서 처리하는 중 예외가 발생한 경우
     */
    @ParameterizedTest
    @CsvSource({"PERMISSION_DENIED,403,PERMISSION_DENIED", "NOT_FOUND,404,ACCESS_TARGET_NOT_FOUND",
                "FAILED_PRECONDITION,409,ACCESS_TARGET_INACTIVE"})
    void mapsAccessDenialAndMissingOrInactiveTargets(Status.Code code, int statusCode, String apiCode) throws Exception {
        doThrow(Status.fromCode(code).asRuntimeException()).when(client).setRole(12, 7, true, null, BEARER);
        mvc.perform(put(ROLE).header(HttpHeaders.AUTHORIZATION, BEARER))
                .andExpect(status().is(statusCode)).andExpect(jsonPath("$.code").value(apiCode));
    }

    /**
     * 사용자 권한 재정의를 허용·거부로 설정하거나 재정의 자체를 지우는 세 경우를 확인한다.
     *
     * @throws Exception 테스트 요청을 MVC 필터와 컨트롤러에서 처리하는 중 예외가 발생한 경우
     */
    @Test
    void supportsAllowDenyAndRemovalOfOverride() throws Exception {
        for (String effect : new String[]{"ALLOW", "DENY"}) {
            mvc.perform(put(PERMISSION).header(HttpHeaders.AUTHORIZATION, BEARER)
                            .contentType(MediaType.APPLICATION_JSON).content("{\"effect\":\"" + effect + "\"}"))
                    .andExpect(status().isNoContent());
        }
        mvc.perform(delete(PERMISSION).header(HttpHeaders.AUTHORIZATION, BEARER)).andExpect(status().isNoContent());
        verify(client).setPermission(12, 4, PERMISSION_OVERRIDE_ALLOW, null, BEARER);
        verify(client).setPermission(12, 4, PERMISSION_OVERRIDE_DENY, null, BEARER);
        verify(client).setPermission(12, 4, PERMISSION_OVERRIDE_CLEAR, null, BEARER);
    }

    /**
     * 정의된 값이 아닌 권한 효과를 보내면 코어를 호출하기 전에 입력 오류로 처리하는지 확인한다.
     *
     * @throws Exception 테스트 요청을 MVC 필터와 컨트롤러에서 처리하는 중 예외가 발생한 경우
     */
    @Test
    void rejectsUnknownEffectBeforeRpc() throws Exception {
        mvc.perform(put(PERMISSION).header(HttpHeaders.AUTHORIZATION, BEARER)
                        .contentType(MediaType.APPLICATION_JSON).content("{\"effect\":\"CLEAR\"}"))
                .andExpect(status().isBadRequest()).andExpect(jsonPath("$.code").value("INVALID_PERMISSION_EFFECT"));
        verifyNoInteractions(client);
    }

    /**
     * 감사 조회 필터를 전달하고 행위자, 대상, 다음 페이지 커서를 응답으로 돌려주는지 확인한다.
     *
     * @throws Exception 테스트 요청을 MVC 필터와 컨트롤러에서 처리하는 중 예외가 발생한 경우
     */
    @Test
    void returnsFilteredAuditPageWithActorTargetAndCursor() throws Exception {
        var entry = AccessAuditEntry.newBuilder().setId(5).setActorUserId(9).setUserId(12)
                .setResourceType("role").setResourceId(7).setRequestId("original-request-id")
                .setAction("role.grant").setOccurredAtUnixSeconds(16000).build();
        when(client.listAudit(12L, 10L, BEARER)).thenReturn(ListAccessAuditResponse.newBuilder()
                .addEntries(entry).setNextBeforeId(5).build());
        mvc.perform(get("/admin/access/audit").param("userId", "12").param("beforeId", "10")
                        .header(HttpHeaders.AUTHORIZATION, BEARER))
                .andExpect(status().isOk())
                .andExpect(jsonPath("$.entries[0].actorUserId").value(9))
                .andExpect(jsonPath("$.entries[0].userId").value(12))
                .andExpect(jsonPath("$.entries[0].resourceId").value(7))
                .andExpect(jsonPath("$.entries[0].requestId").value("original-request-id"))
                .andExpect(jsonPath("$.nextBeforeId").value(5));
    }

    /**
     * 별도 허용 대상에 속하지 않는 관리자 POST가 CSRF 검사에서 거절되는지 확인한다.
     *
     * @throws Exception 테스트 요청을 MVC 필터와 컨트롤러에서 처리하는 중 예외가 발생한 경우
     */
    @Test
    void unrelatedAdminPostStillRequiresCsrf() throws Exception {
        mvc.perform(post(ROLE).header(HttpHeaders.AUTHORIZATION, BEARER)).andExpect(status().isForbidden());
        verifyNoInteractions(client);
    }
}
