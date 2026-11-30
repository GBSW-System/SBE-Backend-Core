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

@WebMvcTest(OperationsController.class)
@Import(WebSecurityConfig.class)
class OperationsControllerTest {
    private static final String AUTH = "Bearer ops-fixture";
    @Autowired MockMvc mvc;
    @MockitoBean ManagedChannel channel;
    @MockitoBean GatewayRpc gateway;
    private OperationsGrpc.OperationsBlockingStub rpc;

    @BeforeEach
    void setup() {
        rpc = mock(OperationsGrpc.OperationsBlockingStub.class);
        when(gateway.forSession(any(OperationsGrpc.OperationsBlockingStub.class), eq(AUTH))).thenReturn(rpc);
    }

    @Test
    void ownSubscriptionsPassOnlyCallerCredentialsToRpc() throws Exception {
        var r = SubscriptionsResponse.newBuilder().addEventTypes("academic.student.class_changed").build();
        when(rpc.ownSubscriptions(Empty.getDefaultInstance())).thenReturn(r);
        mvc.perform(get("/service-account/subscriptions?serviceId=999").header(HttpHeaders.AUTHORIZATION, AUTH))
                .andExpect(status().isOk()).andExpect(jsonPath("$[0]").value("academic.student.class_changed"));
        verify(rpc).ownSubscriptions(Empty.getDefaultInstance());
        verifyNoMoreInteractions(rpc);
    }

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
