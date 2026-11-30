package com.mirukusora26.sbe.configuration;

import com.mirukusora26.sbe.web.WebSecurityConfig;
import com.mirukusora26.sbe.grpc.registry.v1.GetServiceConfigurationResponse;
import com.mirukusora26.sbe.grpc.registry.v1.ListServiceConfigurationRevisionsResponse;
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

import static org.mockito.Mockito.verifyNoInteractions;
import static org.mockito.Mockito.when;
import static org.springframework.test.web.servlet.request.MockMvcRequestBuilders.get;
import static org.springframework.test.web.servlet.request.MockMvcRequestBuilders.post;
import static org.springframework.test.web.servlet.request.MockMvcRequestBuilders.put;
import static org.springframework.test.web.servlet.result.MockMvcResultMatchers.jsonPath;
import static org.springframework.test.web.servlet.result.MockMvcResultMatchers.status;

import io.grpc.Status;

/** 서비스 설정 이력의 페이지 조회와 리비전 기반 수정·복원의 HTTP 계약을 검증한다. */
@WebMvcTest(ServiceConfigurationController.class)
@Import(WebSecurityConfig.class)
public class ServiceConfigurationControllerTest {

    /** 서비스 7의 현재 설정 및 리비전 목록 경로의 기준이다. */
    private static final String URL = "/services/7/configuration";
    /** 서비스 7의 설정 리비전 1을 복원하는 경로다. */
    private static final String RESTORE_URL = URL + "/revisions/1/restore";
    /** 인증이 필요한 요청과 RPC 대역의 인자를 일치시키는 테스트용 Bearer 헤더다. */
    private static final String AUTH = "Bearer test-session";

    /** MockMvc로 HTTP 요청을 보내면 실제 보안 필터와 컨트롤러를 거친다. */
    @Autowired
    private MockMvc mvc;

    /** Rust로 나가는 호출은 테스트가 제어한다. 실제 토큰이나 DB는 필요없다. */
    @MockitoBean
    private ServiceConfigurationClient client;

    /**
     * 리비전 첫 페이지가 최신 순 목록과 다음 페이지를 읽을 기준 리비전을 포함하는지 확인한다.
     *
     * @throws Exception 테스트 요청을 MVC 필터와 컨트롤러에서 처리하는 중 예외가 발생한 경우
     */
    @Test
    void firstPageReturnsRevisionsAndNextCursor() throws Exception {
        // 커서를 생략하면 첫 페이지에 리비전 22부터 3까지, 총 20개가 온다.
        var page = ListServiceConfigurationRevisionsResponse.newBuilder();
        for (long revision = 22; revision >= 3; revision--) {
            page.addRevisions(revision);
        }
        when(client.listConfigurationRevisions(7L, null, AUTH))
                .thenReturn(page.setNextBeforeRevision(3).build());

        mvc.perform(get(URL + "/revisions").header(HttpHeaders.AUTHORIZATION, AUTH))
                .andExpect(status().isOk())
                .andExpect(jsonPath("$.revisions.length()").value(20))
                .andExpect(jsonPath("$.revisions[0]").value(22))
                .andExpect(jsonPath("$.revisions[19]").value(3))
                .andExpect(jsonPath("$.nextBeforeRevision").value(3));
    }

    /**
     * 요청의 커서부터 남은 리비전을 읽고 마지막 페이지에서는 다음 커서를 생략하는지 확인한다.
     *
     * @throws Exception 테스트 요청을 MVC 필터와 컨트롤러에서 처리하는 중 예외가 발생한 경우
     */
    @Test
    void lastPageUsesCursorAndOmitsNextCursor() throws Exception {
        // beforeRevision=3을 전달하면 남은 리비전 2와 1이 온다.
        var page = ListServiceConfigurationRevisionsResponse.newBuilder()
                .addRevisions(2)
                .addRevisions(1)
                .build();
        when(client.listConfigurationRevisions(7L, 3L, AUTH)).thenReturn(page);

        mvc.perform(get(URL + "/revisions")
                        .param("beforeRevision", "3")
                        .header(HttpHeaders.AUTHORIZATION, AUTH))
                .andExpect(status().isOk())
                .andExpect(jsonPath("$.revisions.length()").value(2))
                .andExpect(jsonPath("$.revisions[0]").value(2))
                .andExpect(jsonPath("$.revisions[1]").value(1))
                .andExpect(jsonPath("$.nextBeforeRevision").doesNotHaveJsonPath());
    }

    /**
     * 현재 리비전을 명시하지 않은 설정 변경은 저장을 시도하기 전에 HTTP 400으로 거절하는지 확인한다.
     *
     * @throws Exception 테스트 요청을 MVC 필터와 컨트롤러에서 처리하는 중 예외가 발생한 경우
     */
    @Test
    void missingExpectedRevisionReturns400() throws Exception {
        // configuration은 유효하고 expectedRevision만 빠진 요청이다.
        mvc.perform(put(URL)
                        .header(HttpHeaders.AUTHORIZATION, AUTH)
                        .contentType(MediaType.APPLICATION_JSON)
                        .content("""
                                {"configuration": {"enabled": true}}
                                """))
                .andExpect(status().isBadRequest());

        // 입력 검증에서 끝나야하므로 저장 요청도 한 번도 발생하지 않아야 한다.
        verifyNoInteractions(client);
    }

    /**
     * 설정 갱신에 성공하면 새 리비전을 반환하고 설정 본문은 응답에 포함하지 않는지 확인한다.
     *
     * @throws Exception 테스트 요청을 MVC 필터와 컨트롤러에서 처리하는 중 예외가 발생한 경우
     */
    @Test
    void successfulUpdateReturnsConfigurationRevision() throws Exception {
        // 서비스 7의 리비전 0을 수정하면 Rust가 새 리비전 1을 반환한다고 가정한다.
        when(client.updateConfiguration(7L, 0L, "{\"enabled\":true}", AUTH))
                .thenReturn(1L);

        mvc.perform(put(URL)
                        .header(HttpHeaders.AUTHORIZATION, AUTH)
                        .contentType(MediaType.APPLICATION_JSON)
                        .content("""
                                {"expectedRevision":0,"configuration":{"enabled":true}}
                                """))
                .andExpect(status().isOk())
                .andExpect(jsonPath("$.configurationRevision").value(1))
                .andExpect(jsonPath("$.configuration").doesNotExist());
    }

    /**
     * 기대 리비전이 오래된 경우 HTTP 409와 공개 오류 코드 REVISION_CONFLICT를 돌려주는지 확인한다.
     *
     * @throws Exception 테스트 요청을 MVC 필터와 컨트롤러에서 처리하는 중 예외가 발생한 경우
     */
    @Test
    void staleRevisionReturns409() throws Exception {
        // 다른 관리자가 먼저 저장해서 Rust가 리비전 3의 수정을 거절한 상황이다.
        when(client.updateConfiguration(7L, 3L, "{\"enabled\":true}", AUTH))
                .thenThrow(Status.ABORTED.asRuntimeException());

        // 사용자가 마지막으로 읽었던 리비전 3을 그대로 보낸다.
        mvc.perform(put(URL)
                        .header(HttpHeaders.AUTHORIZATION, AUTH)
                        .contentType(MediaType.APPLICATION_JSON)
                        .content("""
                                {"expectedRevision":3,"configuration":{"enabled":true}}
                                """))
                .andExpect(status().isConflict())
                .andExpect(jsonPath("$.code").value("REVISION_CONFLICT"))
                .andExpect(result -> {
                    String id = result.getResponse().getHeader("X-Request-Id");
                    org.junit.jupiter.api.Assertions.assertNotNull(id);
                    org.junit.jupiter.api.Assertions.assertFalse(id.isBlank());
                    jsonPath("$.requestId").value(id).match(result);
                });
    }

    /**
     * 지정한 과거 리비전의 설정을 JSON 값과 그 리비전 번호로 반환하는지 확인한다.
     *
     * @throws Exception 테스트 요청을 MVC 필터와 컨트롤러에서 처리하는 중 예외가 발생한 경우
     */
    @Test
    void readsRequestedRevision() throws Exception {
        // Rust가 보낸 JSON 문자열이 HTTP 응답에서는 JSON 개체로 전달되어야한다.
        var saved = GetServiceConfigurationResponse.newBuilder()
                .setConfigurationRevision(1)
                .setConfigurationJson("{\"enabled\":true}")
                .build();
        when(client.getConfigurationAtRevision(7L, 1L, AUTH)).thenReturn(saved);

        mvc.perform(get(URL + "/revisions/{revision}", 1)
                        .header(HttpHeaders.AUTHORIZATION, AUTH))
                .andExpect(status().isOk())
                .andExpect(jsonPath("$.configurationRevision").value(1))
                .andExpect(jsonPath("$.configuration.enabled").value(true));
    }

    /**
     * 대상 서비스에 요청한 설정 이력이 없으면 HTTP 404와 REVISION_NOT_FOUND를 반환하는지 확인한다.
     *
     * @throws Exception 테스트 요청을 MVC 필터와 컨트롤러에서 처리하는 중 예외가 발생한 경우
     */
    @Test
    void missingRevisionReturns404() throws Exception {
        // 서비스 7은 있지만 요청한 리비전 99가 없는 경우이다.
        when(client.getConfigurationAtRevision(7L, 99L, AUTH))
                .thenThrow(Status.NOT_FOUND.asRuntimeException());

        mvc.perform(get(URL + "/revisions/{revision}", 99)
                        .header(HttpHeaders.AUTHORIZATION, AUTH))
                .andExpect(status().isNotFound())
                .andExpect(jsonPath("$.code").value("REVISION_NOT_FOUND"));
    }

    /**
     * 설정 이력을 조회할 권한이 없는 사용자에게 HTTP 403을 반환하는지 확인한다.
     *
     * @throws Exception 테스트 요청을 MVC 필터와 컨트롤러에서 처리하는 중 예외가 발생한 경우
     */
    @Test
    void historyPermissionDeniedReturns403() throws Exception {
        // Rust가 읽기 권한을 거부하면 Java도 403과 권한 오류 코드를 돌려준다.
        when(client.getConfigurationAtRevision(7L, 1L, AUTH))
                .thenThrow(Status.PERMISSION_DENIED.asRuntimeException());

        mvc.perform(get(URL + "/revisions/{revision}", 1)
                        .header(HttpHeaders.AUTHORIZATION, AUTH))
                .andExpect(status().isForbidden())
                .andExpect(jsonPath("$.code").value("PERMISSION_DENIED"));
    }

    /**
     * 복원 요청이 원본 리비전과 기대 리비전을 전달하고 새로 작성한 리비전을 돌려주는지 확인한다.
     *
     * @throws Exception 테스트 요청을 MVC 필터와 컨트롤러에서 처리하는 중 예외가 발생한 경우
     */
    @Test
    void restoresSourceRevisionAsANewRevision() throws Exception {
        // 경로의 원본은 1, 클라이언트가 확인한 현재 리비전은 2다.
        when(client.restoreConfiguration(7L, 2L, 1L, AUTH)).thenReturn(3L);

        mvc.perform(post(RESTORE_URL).header(HttpHeaders.AUTHORIZATION, AUTH)
                        .contentType(MediaType.APPLICATION_JSON)
                        .content("{\"expectedRevision\":2}"))
                .andExpect(status().isOk())
                .andExpect(jsonPath("$.configurationRevision").value(3));
    }

    /**
     * 복원 RPC의 실패 사유별로 HTTP 상태와 설정 API 오류 코드가 일치하는지 확인한다.
     *
     * @param reason 복원 RPC가 반환할 gRPC 오류 코드
     * @param httpStatus 복원 요청에서 기대하는 HTTP 상태 코드
     * @param apiCode 오류 응답 본문에서 기대하는 공개 API 코드
     * @throws Exception 테스트 요청을 MVC 필터와 컨트롤러에서 처리하는 중 예외가 발생한 경우
     */
    @ParameterizedTest
    @CsvSource({
            "UNAUTHENTICATED, 401, AUTHENTICATION_REQUIRED",
            "PERMISSION_DENIED, 403, PERMISSION_DENIED",
            "NOT_FOUND, 404, RESTORE_TARGET_NOT_FOUND",
            "ABORTED, 409, REVISION_CONFLICT"
    })
    void mapsRestoreRpcErrors(Status.Code reason, int httpStatus, String apiCode) throws Exception {
        when(client.restoreConfiguration(7L, 2L, 1L, AUTH))
                .thenThrow(Status.fromCode(reason).asRuntimeException());

        mvc.perform(post(RESTORE_URL).header(HttpHeaders.AUTHORIZATION, AUTH)
                        .contentType(MediaType.APPLICATION_JSON)
                        .content("{\"expectedRevision\":2}"))
                .andExpect(status().is(httpStatus))
                .andExpect(jsonPath("$.code").value(apiCode));
    }

    /**
     * 복원 요청의 기대 리비전이 누락되거나 정수 범위를 벗어나면 RPC 호출을 차단하는지 확인한다.
     *
     * @param body 유효성 검사를 거쳐야 하는 테스트 JSON 본문
     * @throws Exception 테스트 요청을 MVC 필터와 컨트롤러에서 처리하는 중 예외가 발생한 경우
     */
    @ParameterizedTest
    @ValueSource(strings = {
            "{}", "{\"expectedRevision\":null}", "{\"expectedRevision\":-1}",
            "{\"expectedRevision\":\"2\"}", "{\"expectedRevision\":2.5}",
            "{\"expectedRevision\":9223372036854775808}"
    })
    void invalidRestoreRevisionStopsBeforeRpc(String body) throws Exception {
        mvc.perform(post(RESTORE_URL).header(HttpHeaders.AUTHORIZATION, AUTH)
                        .contentType(MediaType.APPLICATION_JSON).content(body))
                .andExpect(status().isBadRequest())
                .andExpect(jsonPath("$.code").value("INVALID_EXPECTED_REVISION"));
        verifyNoInteractions(client);
    }

    /**
     * 복원 경로 이외의 리비전 URL에 POST해도 복원용 CSRF 예외가 적용되지 않는지 확인한다.
     *
     * @throws Exception 테스트 요청을 MVC 필터와 컨트롤러에서 처리하는 중 예외가 발생한 경우
     */
    @Test
    void postingToARevisionWithoutRestoreStillRequiresCsrf() throws Exception {
        // 복원과 경로가 다르면 Bearer 헤더가 있어도 POST의 CSRF 검사가 적용된다.
        mvc.perform(post(URL + "/revisions/1").header(HttpHeaders.AUTHORIZATION, AUTH)
                        .contentType(MediaType.APPLICATION_JSON)
                        .content("{\"expectedRevision\":2}"))
                .andExpect(status().isForbidden());
        verifyNoInteractions(client);
    }
}
