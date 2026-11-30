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

@WebMvcTest(ServiceConfigurationController.class)
@Import(WebSecurityConfig.class)
public class ServiceConfigurationControllerTest {

    private static final String URL = "/services/7/configuration";
    private static final String RESTORE_URL = URL + "/revisions/1/restore";
    private static final String AUTH = "Bearer test-session";

    // MockMvc로 HTTP 요청을 보내면 실제 보안 필터와 컨트롤러를 거친다.
    @Autowired
    private MockMvc mvc;

    // Rust로 나가는 호출은 테스트가 제어한다. 실제 토큰이나 DB는 필요없다.
    @MockitoBean
    private ServiceConfigurationClient client;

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
