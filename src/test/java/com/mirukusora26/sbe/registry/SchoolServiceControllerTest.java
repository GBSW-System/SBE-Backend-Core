package com.mirukusora26.sbe.registry;

import com.mirukusora26.sbe.web.WebSecurityConfig;
import com.mirukusora26.sbe.grpc.services.v1.*;
import io.grpc.Status;
import org.junit.jupiter.api.Test;
import org.springframework.beans.factory.annotation.Autowired;
import org.springframework.boot.webmvc.test.autoconfigure.WebMvcTest;
import org.springframework.context.annotation.Import;
import org.springframework.http.HttpHeaders;
import org.springframework.http.MediaType;
import org.springframework.test.context.bean.override.mockito.MockitoBean;
import org.springframework.test.web.servlet.MockMvc;

import static org.hamcrest.Matchers.containsString;
import static org.mockito.Mockito.*;
import static org.springframework.test.web.servlet.request.MockMvcRequestBuilders.*;
import static org.springframework.test.web.servlet.result.MockMvcResultMatchers.*;

/** 서비스 등록·활성화와 서비스 계정 발급·폐기가 소유 서비스의 범위에서 처리되는지 검증한다. */
@WebMvcTest(SchoolServiceController.class)
@Import(WebSecurityConfig.class)
class SchoolServiceControllerTest {
    /** 서블릿 컨테이너 없이 보안 필터와 컨트롤러에 HTTP 요청을 전달한다. */
    @Autowired MockMvc mvc;
    /** 서비스 등록·계정 RPC의 응답과 오류를 재현하고 전달된 요청을 확인하는 대역이다. */
    @MockitoBean SchoolServiceClient client;
    /** 인증이 필요한 요청과 RPC 대역의 인자를 일치시키는 테스트용 Bearer 헤더다. */
    private static final String AUTH = "Bearer registry-test";

    /**
     * 의존 서비스 ID가 등록 요청에 유지되고 오래된 리비전으로 상태를 변경하면 409가 되는지 확인한다.
     *
     * @throws Exception 테스트 요청을 MVC 필터와 컨트롤러에서 처리하는 중 예외가 발생한 경우
     */
    @Test
    void registrationAndLifecycleUseDependencyIdsAndExpectedRevision() throws Exception {
        var register = RegisterServiceRequest.newBuilder().setCode("dorm").setName("기숙사").addRequiredServiceIds(5).build();
        var info = ServiceInfo.newBuilder().setId(7).setCode("dorm").setName("기숙사").addRequiredServiceIds(5);
        when(client.register(register, AUTH)).thenReturn(info.setStatus("INACTIVE").setRevision(1).build());
        mvc.perform(post("/admin/services").header(HttpHeaders.AUTHORIZATION, AUTH).contentType(MediaType.APPLICATION_JSON)
                        .content("{\"code\":\"dorm\",\"name\":\"기숙사\",\"requiredServiceIds\":[5]}"))
                .andExpect(status().isCreated()).andExpect(jsonPath("$.requiredServiceIds[0]").value(5))
                .andExpect(jsonPath("$.status").value("INACTIVE"));
        var activate = SetServiceStatusRequest.newBuilder().setId(7).setActive(true).setExpectedRevision(1).build();
        when(client.status(activate, AUTH)).thenThrow(Status.FAILED_PRECONDITION.asRuntimeException());
        mvc.perform(put("/admin/services/7/status").header(HttpHeaders.AUTHORIZATION, AUTH).contentType(MediaType.APPLICATION_JSON)
                        .content("{\"active\":true,\"expectedRevision\":1}"))
                .andExpect(status().isConflict()).andExpect(jsonPath("$.code").value("SERVICE_STATE_CONFLICT"));
    }

    /**
     * 서비스 상태 변경에 잘못된 리비전을 보내면 Rust 호출 전에 입력을 거절하는지 확인한다.
     *
     * @throws Exception 테스트 요청을 MVC 필터와 컨트롤러에서 처리하는 중 예외가 발생한 경우
     */
    @Test
    void malformedRevisionNeverReachesRust() throws Exception {
        mvc.perform(put("/admin/services/7/status").header("Authorization", "Bearer test").contentType(MediaType.APPLICATION_JSON)
                        .content("{\"active\":true,\"expectedRevision\":9223372036854775808}"))
                .andExpect(status().isBadRequest());
        verifyNoInteractions(client);
    }

    /**
     * 서비스 계정 발급과 폐기에 소유 서비스 ID를 전달하고 발급된 토큰의 캐싱을 금지하는지 확인한다.
     *
     * @throws Exception 테스트 요청을 MVC 필터와 컨트롤러에서 처리하는 중 예외가 발생한 경우
     */
    @Test
    void issuanceAndRevocationStayUnderTheOwner() throws Exception {
        var req = IssueServiceAccountRequest.newBuilder().setServiceId(7).setName("worker").addScopes("events.consume").build();
        when(client.issue(req, AUTH)).thenReturn(IssuedServiceAccount.newBuilder().setAccountId(8).setAccessToken("demo").build());
        mvc.perform(post("/admin/services/7/accounts").header(HttpHeaders.AUTHORIZATION, AUTH)
                        .contentType(MediaType.APPLICATION_JSON).content("{\"name\":\"worker\",\"scopes\":[\"events.consume\"]}"))
                .andExpect(status().isCreated()).andExpect(header().string(HttpHeaders.CACHE_CONTROL,containsString("no-store")))
                .andExpect(jsonPath("$.accountId").value(8)).andExpect(jsonPath("$.accessToken").value("demo"));
        mvc.perform(delete("/admin/services/7/accounts/8").header(HttpHeaders.AUTHORIZATION, AUTH))
                .andExpect(status().isNoContent());
        verify(client).revoke(7, 8, AUTH);
    }

    /**
     * 서비스 전용 토큰으로 자기 설정을 조회하고 설정 JSON과 소유 서비스 ID를 반환하는지 확인한다.
     *
     * @throws Exception 테스트 요청을 MVC 필터와 컨트롤러에서 처리하는 중 예외가 발생한 경우
     */
    @Test
    void ownSettingsUseTheServiceCredential() throws Exception {
        when(client.ownConfiguration(AUTH)).thenReturn(OwnConfiguration.newBuilder().setServiceId(7)
                .setConfigurationRevision(2).setConfigurationJson("{\"ready\":true}").build());
        mvc.perform(get("/service-account/configuration").header(HttpHeaders.AUTHORIZATION, AUTH))
                .andExpect(status().isOk()).andExpect(jsonPath("$.configuration.ready").value(true))
                .andExpect(jsonPath("$.serviceId").value(7));
    }
}
