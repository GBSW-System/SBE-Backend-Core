package com.mirukusora26.sbe.apidocs;

import com.mirukusora26.sbe.grpc.ops.v1.OperationsGrpc;
import com.mirukusora26.sbe.rpc.GatewayRpc;
import com.mirukusora26.sbe.web.WebSecurityConfig;
import io.grpc.ManagedChannel;
import io.grpc.Status;
import java.util.List;
import org.junit.jupiter.api.BeforeEach;
import org.junit.jupiter.api.Test;
import org.springframework.beans.factory.annotation.Autowired;
import org.springframework.boot.webmvc.test.autoconfigure.WebMvcTest;
import org.springframework.context.annotation.Import;
import org.springframework.test.context.bean.override.mockito.MockitoBean;
import org.springframework.test.web.servlet.MockMvc;
import tools.jackson.databind.json.JsonMapper;

import static org.mockito.ArgumentMatchers.any;
import static org.mockito.ArgumentMatchers.eq;
import static org.mockito.Mockito.doReturn;
import static org.mockito.Mockito.mock;
import static org.mockito.Mockito.verifyNoInteractions;
import static org.mockito.Mockito.when;
import static org.springframework.test.web.servlet.request.MockMvcRequestBuilders.get;
import static org.springframework.test.web.servlet.result.MockMvcResultMatchers.forwardedUrl;
import static org.springframework.test.web.servlet.result.MockMvcResultMatchers.header;
import static org.springframework.test.web.servlet.result.MockMvcResultMatchers.jsonPath;
import static org.springframework.test.web.servlet.result.MockMvcResultMatchers.status;

@WebMvcTest(AdminApiDocsController.class)
@Import(WebSecurityConfig.class)
class AdminApiDocsControllerTest {
    private static final String HOME = "/admin/api-docs";
    private static final String CATALOG = HOME + "/catalog";
    private static final String OPERATOR = "Bearer sample-operator";

    @Autowired MockMvc mvc;
    @Autowired JsonMapper json;
    @MockitoBean ManagedChannel channel;
    @MockitoBean GatewayRpc gateway;
    @MockitoBean ApiDocsSources sources;

    private final OperationsGrpc.OperationsBlockingStub ops = mock(OperationsGrpc.OperationsBlockingStub.class);

    @BeforeEach
    void connect() {
        doReturn(ops).when(gateway).forSession(any(OperationsGrpc.OperationsBlockingStub.class), eq(OPERATOR));
    }

    @Test
    void publicPageContainsOnlyTheLoginShell() throws Exception {
        mvc.perform(get(HOME)).andExpect(status().isOk())
                .andExpect(header().string("Cache-Control", "no-store"))
                .andExpect(header().exists("Content-Security-Policy"));
        verifyNoInteractions(sources, ops);
    }

    @Test
    void rejectsAnonymousAndAmbiguousCredentialsBeforeReadingSources() throws Exception {
        mvc.perform(get(CATALOG)).andExpect(status().isUnauthorized());
        mvc.perform(get(CATALOG + "/sbe")).andExpect(status().isUnauthorized());
        mvc.perform(get(CATALOG + "/inventory").header("Authorization", OPERATOR, OPERATOR))
                .andExpect(status().isUnauthorized());
        verifyNoInteractions(sources, ops);
    }

    @Test
    void doesNotContactSourcesWhenOperationsPermissionIsMissing() throws Exception {
        when(ops.coreReadiness(any())).thenThrow(Status.PERMISSION_DENIED.asRuntimeException());
        mvc.perform(get(CATALOG).header("Authorization", OPERATOR)).andExpect(status().isForbidden());
        mvc.perform(get(CATALOG + "/sbe").header("Authorization", OPERATOR)).andExpect(status().isForbidden());
        mvc.perform(get(CATALOG + "/attendance").header("Authorization", OPERATOR)).andExpect(status().isForbidden());
        verifyNoInteractions(sources);
    }

    @Test
    void returnsOnlyConfiguredCodesAndTheSelectedJsonForTheOperator() throws Exception {
        when(sources.codes()).thenReturn(List.of("sbe", "attendance", "inventory"));
        when(sources.read("inventory")).thenReturn(json.readTree("{\"openapi\":\"3.1.0\",\"paths\":{}}"));
        when(sources.read("unknown")).thenThrow(new ApiDocsSources.Failure(ApiDocsSources.Reason.NOT_FOUND));
        mvc.perform(get(CATALOG).header("Authorization", OPERATOR)).andExpect(status().isOk())
                .andExpect(header().string("Cache-Control", "no-store"))
                .andExpect(jsonPath("$.sources[0].code").value("sbe"))
                .andExpect(jsonPath("$.sources[0].name").value("SBE Core"))
                .andExpect(jsonPath("$.sources[1].code").value("attendance"))
                .andExpect(jsonPath("$.sources[2].code").value("inventory"))
                .andExpect(jsonPath("$.sources.length()").value(3));
        mvc.perform(get(CATALOG + "/inventory").header("Authorization", OPERATOR)).andExpect(status().isOk())
                .andExpect(header().string("Cache-Control", "no-store"))
                .andExpect(jsonPath("$.openapi").value("3.1.0"));
        mvc.perform(get(CATALOG + "/unknown").header("Authorization", OPERATOR)).andExpect(status().isNotFound());
    }

    @Test
    void forwardsTheCoreSpecAfterCheckingOperatorAccess() throws Exception {
        mvc.perform(get(CATALOG + "/sbe").header("Authorization", OPERATOR))
                .andExpect(status().isOk())
                .andExpect(header().string("Cache-Control", "no-store"))
                .andExpect(forwardedUrl("/v3/api-docs"));
        verifyNoInteractions(sources);
    }
}
