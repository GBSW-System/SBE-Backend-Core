package com.mirukusora26.sbe.operations;

import com.mirukusora26.sbe.rpc.GatewayRpc;
import com.mirukusora26.sbe.web.WebSecurityConfig;
import com.google.protobuf.Empty;
import com.mirukusora26.sbe.grpc.ops.v1.*;
import io.grpc.ManagedChannel;
import io.grpc.Status;
import org.junit.jupiter.api.BeforeEach;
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

/** 서비스 계정과 관리자가 사용할 수 있는 운영 API의 범위와 응답 형식을 검증한다. */
@WebMvcTest(OperationsController.class)
@Import(WebSecurityConfig.class)
class OperationsControllerTest {
    /** 인증이 필요한 요청과 RPC 대역의 인자를 일치시키는 테스트용 Bearer 헤더다. */
    private static final String AUTH = "Bearer ops-fixture";
    /** 서블릿 컨테이너 없이 보안 필터와 컨트롤러에 HTTP 요청을 전달한다. */
    @Autowired MockMvc mvc;
    /** 실제 gRPC 연결을 열지 않고 스텁을 구성하기 위한 채널 대역이다. */
    @MockitoBean ManagedChannel channel;
    /** 호출자의 인증 헤더에 맞는 RPC 스텁을 돌려주는 게이트웨이 대역이다. */
    @MockitoBean GatewayRpc gateway;
    /** 운영 관리 RPC의 응답과 오류를 재현하고 전달된 요청을 확인하는 대역이다. */
    private OperationsGrpc.OperationsBlockingStub rpc;

    /** 운영 관리 요청의 인증 헤더가 맞을 때 해당 RPC 스텁을 돌려주도록 설정한다. */
    @BeforeEach
    void setup() {
        rpc = mock(OperationsGrpc.OperationsBlockingStub.class);
        when(gateway.forSession(any(OperationsGrpc.OperationsBlockingStub.class), eq(AUTH))).thenReturn(rpc);
    }

    /**
     * 서비스 계정의 구독 조회가 호출자의 인증 정보로 대상 서비스를 정하는지 확인한다.
     *
     * @throws Exception 테스트 요청을 MVC 필터와 컨트롤러에서 처리하는 중 예외가 발생한 경우
     */
    @Test
    void ownSubscriptionsPassOnlyCallerCredentialsToRpc() throws Exception {
        var r = SubscriptionsResponse.newBuilder().addEventTypes("academic.student.class_changed").build();
        when(rpc.ownSubscriptions(Empty.getDefaultInstance())).thenReturn(r);
        mvc.perform(get("/service-account/subscriptions?serviceId=999").header(HttpHeaders.AUTHORIZATION, AUTH))
                .andExpect(status().isOk()).andExpect(jsonPath("$[0]").value("academic.student.class_changed"));
        verify(rpc).ownSubscriptions(Empty.getDefaultInstance());
        verifyNoMoreInteractions(rpc);
    }

    /**
     * 토큰 교체가 정수 리비전을 요구하고 새 토큰에 캐싱 금지 헤더를 붙이는지 확인한다.
     *
     * @throws Exception 테스트 요청을 MVC 필터와 컨트롤러에서 처리하는 중 예외가 발생한 경우
     */
    @Test
    void rotationRequiresIntegralRevisionAndDoesNotCacheNewCredential() throws Exception {
        String path = "/admin/services/3/accounts/5/rotate";
        mvc.perform(post(path).header(HttpHeaders.AUTHORIZATION, AUTH).contentType(MediaType.APPLICATION_JSON)
                .content("{\"expectedRevision\":1.5}")).andExpect(status().isBadRequest());
        verifyNoInteractions(rpc);
        when(rpc.rotateAccount(RotationRequest.newBuilder().setServiceId(3).setAccountId(5).setExpectedRevision(1).build()))
                .thenReturn(Credential.newBuilder().setAccountId(5).setAccessToken("test-new-token").setRevision(2).build());
        mvc.perform(post(path).header(HttpHeaders.AUTHORIZATION, AUTH).contentType(MediaType.APPLICATION_JSON)
                .content("{\"expectedRevision\":1}")).andExpect(status().isOk())
                .andExpect(header().string("Cache-Control", containsString("no-store")))
                .andExpect(jsonPath("$.accessToken").value("test-new-token")).andExpect(jsonPath("$.revision").value(2));
    }

    /**
     * 서비스 계정의 작업 목록은 URL 변수로 소유 범위를 바꿀 수 없고 관리자 조회만 서비스 필터를 전달하는지 확인한다.
     *
     * @throws Exception 테스트 요청을 MVC 필터와 컨트롤러에서 처리하는 중 예외가 발생한 경우
     */
    @Test
    void ownerJobsCannotSelectAnotherServiceWithQueryParameterAndAdminFiltersByService() throws Exception {
        var owner = JobQuery.newBuilder().setStatus("DEAD_LETTER").setBeforeId(9);
        when(rpc.listJobs(owner.build())).thenReturn(JobPage.getDefaultInstance());
        mvc.perform(get("/service-account/jobs?serviceId=999&status=DEAD_LETTER&beforeId=9")
                .header(HttpHeaders.AUTHORIZATION, AUTH)).andExpect(status().isOk())
                .andExpect(jsonPath("$.items").isArray());
        verify(rpc).listJobs(owner.build());
        var admin = owner.setServiceId(4).build();
        when(rpc.listJobs(admin)).thenThrow(Status.PERMISSION_DENIED.asRuntimeException());
        mvc.perform(get("/admin/services/4/jobs?status=DEAD_LETTER&beforeId=9").header(HttpHeaders.AUTHORIZATION, AUTH))
                .andExpect(status().isForbidden()).andExpect(jsonPath("$.code").value("PERMISSION_DENIED"));
    }

    /**
     * 설정 스키마가 JSON 객체로 반환되고 개인정보 접근 감사 조회가 전용 요청으로 전달되는지 확인한다.
     *
     * @throws Exception 테스트 요청을 MVC 필터와 컨트롤러에서 처리하는 중 예외가 발생한 경우
     */
    @Test
    void schemaReadReturnsJsonObjectAndPrivacyAuditUsesDedicatedAuthority() throws Exception {
        var key = ServiceKey.newBuilder().setServiceId(1).build();
        when(rpc.getSchema(key)).thenReturn(ConfigSchema.newBuilder().setRevision(3)
                .setSchemaJson("{\"type\":\"object\"}").build());
        mvc.perform(get("/admin/services/1/configuration/schema").header(HttpHeaders.AUTHORIZATION, AUTH))
                .andExpect(status().isOk()).andExpect(jsonPath("$.schema.type").value("object"));
        var audit = AuditQuery.newBuilder().setTargetUserId(17).setPrivacy(true).build();
        when(rpc.searchAudit(audit)).thenReturn(AuditPage.getDefaultInstance());
        mvc.perform(get("/admin/privacy/access?targetUserId=17").header(HttpHeaders.AUTHORIZATION, AUTH))
                .andExpect(status().isOk());
        verify(rpc).searchAudit(audit);
    }
}
