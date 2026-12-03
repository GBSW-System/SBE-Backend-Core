package com.mirukusora26.sbe.apidocs;

import com.google.protobuf.ByteString;
import com.mirukusora26.sbe.grpc.apidoc.v1.ApiDocHistoryGrpc;
import com.mirukusora26.sbe.grpc.apidoc.v1.FetchResult;
import com.mirukusora26.sbe.grpc.apidoc.v1.RevisionList;
import com.mirukusora26.sbe.grpc.apidoc.v1.RevisionSummary;
import com.mirukusora26.sbe.grpc.apidoc.v1.SourceStatus;
import com.mirukusora26.sbe.grpc.apidoc.v1.SpecRevision;
import com.mirukusora26.sbe.grpc.ops.v1.OperationsGrpc;
import com.mirukusora26.sbe.rpc.GatewayRpc;
import com.mirukusora26.sbe.web.WebSecurityConfig;
import io.grpc.ManagedChannel;
import io.grpc.Status;
import java.nio.charset.StandardCharsets;
import java.util.List;
import org.junit.jupiter.api.BeforeEach;
import org.junit.jupiter.api.Test;
import org.springframework.beans.factory.annotation.Autowired;
import org.springframework.boot.webmvc.test.autoconfigure.WebMvcTest;
import org.springframework.context.annotation.Import;
import org.springframework.test.context.bean.override.mockito.MockitoBean;
import org.springframework.test.web.servlet.MockMvc;

import static org.mockito.ArgumentMatchers.any;
import static org.mockito.ArgumentMatchers.argThat;
import static org.mockito.ArgumentMatchers.eq;
import static org.mockito.Mockito.doReturn;
import static org.mockito.Mockito.mock;
import static org.mockito.Mockito.verify;
import static org.mockito.Mockito.verifyNoInteractions;
import static org.mockito.Mockito.when;
import static org.springframework.test.web.servlet.request.MockMvcRequestBuilders.get;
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

    @MockitoBean ManagedChannel channel;
    @MockitoBean GatewayRpc gateway;
    @MockitoBean ApiDocsSources sources;
    @MockitoBean CoreApiDocSpec coreSpec;
    private final ApiDocHistoryGrpc.ApiDocHistoryBlockingStub history =
            mock(ApiDocHistoryGrpc.ApiDocHistoryBlockingStub.class);
    private static final String FIXTURE = "{\"openapi\":\"3.1.0\",\"paths\":{}}";

    private final OperationsGrpc.OperationsBlockingStub ops = mock(OperationsGrpc.OperationsBlockingStub.class);

    @BeforeEach
    void connect() {
        doReturn(ops).when(gateway).forSession(any(OperationsGrpc.OperationsBlockingStub.class), eq(OPERATOR));
        doReturn(history).when(gateway).forSession(any(ApiDocHistoryGrpc.ApiDocHistoryBlockingStub.class), eq(OPERATOR));
    }

    @Test
    void publicPageContainsOnlyTheLoginShell() throws Exception {
        mvc.perform(get(HOME)).andExpect(status().isOk())
                .andExpect(header().string("Cache-Control", "no-store"))
                .andExpect(header().exists("Content-Security-Policy"));
        verifyNoInteractions(sources, ops, history, coreSpec);
    }

    @Test
    void rejectsAnonymousAndAmbiguousCredentialsBeforeReadingSources() throws Exception {
        mvc.perform(get(CATALOG)).andExpect(status().isUnauthorized());
        mvc.perform(get(CATALOG + "/sbe")).andExpect(status().isUnauthorized());
        mvc.perform(get(CATALOG + "/inventory").header("Authorization", OPERATOR, OPERATOR))
                .andExpect(status().isUnauthorized());
        verifyNoInteractions(sources, ops, history, coreSpec);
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
        when(sources.read("inventory")).thenReturn(FIXTURE.getBytes(StandardCharsets.UTF_8));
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
    void recordsTheCoreSpecAfterCheckingOperatorAccess() throws Exception {
        when(coreSpec.read(any())).thenReturn(FIXTURE.getBytes(StandardCharsets.UTF_8));
        mvc.perform(get(CATALOG + "/sbe").header("Authorization", OPERATOR))
                .andExpect(status().isOk())
                .andExpect(header().string("Cache-Control", "no-store"))
                .andExpect(jsonPath("$.openapi").value("3.1.0"));
        verify(history).observe(argThat(req -> req.getSourceCode().equals("sbe")
                && req.getResult() == FetchResult.FETCH_RESULT_OK
                && req.getDocumentJson().toStringUtf8().equals(FIXTURE)));
        verifyNoInteractions(sources);
    }

    @Test
    void showsIndependentStatusAndExistingRevisions() throws Exception {
        when(sources.codes()).thenReturn(List.of("inventory"));
        when(history.getStatus(any())).thenReturn(SourceStatus.newBuilder().setRegistryStatus("ACTIVE")
                .addActivePorts(8089).setLastPortReportAt(42).setLastFetchAt(45)
                .setLastFetchResult(FetchResult.FETCH_RESULT_AUTH_FAILED).setLatestRevision(3).build());
        when(history.listRevisions(any())).thenReturn(RevisionList.newBuilder()
                .addItems(RevisionSummary.newBuilder().setRevision(3).setRecordedAt(41).setSha256("sample")).build());
        when(history.getRevision(any())).thenReturn(SpecRevision.newBuilder()
                .setDocumentJson(ByteString.copyFromUtf8(FIXTURE)).build());
        mvc.perform(get(CATALOG + "/inventory/status").header("Authorization", OPERATOR))
                .andExpect(status().isOk()).andExpect(jsonPath("$.registryStatus").value("ACTIVE"))
                .andExpect(jsonPath("$.activePorts[0]").value(8089))
                .andExpect(jsonPath("$.lastFetchResult").value("AUTH_FAILED"));
        mvc.perform(get(CATALOG + "/inventory/revisions").header("Authorization", OPERATOR))
                .andExpect(status().isOk()).andExpect(jsonPath("$.items[0].revision").value(3));
        mvc.perform(get(CATALOG + "/inventory/revisions/3").header("Authorization", OPERATOR))
                .andExpect(status().isOk()).andExpect(jsonPath("$.openapi").value("3.1.0"));
    }

    @Test
    void recordsUpstreamAuthFailureWithoutForwardingUpstreamDetails() throws Exception {
        when(sources.codes()).thenReturn(List.of("inventory"));
        when(sources.read("inventory")).thenThrow(new ApiDocsSources.Failure(ApiDocsSources.Reason.AUTH_FAILED));
        mvc.perform(get(CATALOG + "/inventory").header("Authorization", OPERATOR))
                .andExpect(status().isBadGateway()).andExpect(jsonPath("$.code").value("API_DOCS_SOURCE_AUTH_FAILED"));
        verify(history).observe(argThat(req -> req.getResult() == FetchResult.FETCH_RESULT_AUTH_FAILED
                && req.getDocumentJson().isEmpty()));
    }
}
