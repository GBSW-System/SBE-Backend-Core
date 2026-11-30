package com.mirukusora26.sbe.access;

import com.mirukusora26.sbe.rpc.GatewayRpc;
import com.mirukusora26.sbe.web.WebSecurityConfig;
import static org.mockito.Mockito.*;
import static org.springframework.test.web.servlet.request.MockMvcRequestBuilders.*;
import static org.springframework.test.web.servlet.result.MockMvcResultMatchers.*;

import com.google.protobuf.Empty;
import com.mirukusora26.sbe.grpc.directory.v1.*;

import io.grpc.ManagedChannel;
import io.grpc.Status;

import org.junit.jupiter.api.BeforeEach;
import org.junit.jupiter.api.Test;
import org.springframework.beans.factory.annotation.Autowired;
import org.springframework.boot.webmvc.test.autoconfigure.WebMvcTest;
import org.springframework.context.annotation.Import;
import org.springframework.http.MediaType;
import org.springframework.test.context.bean.override.mockito.MockitoBean;
import org.springframework.test.web.servlet.MockMvc;

@WebMvcTest(AccountDirectoryController.class)
@Import(WebSecurityConfig.class)
class AccountDirectoryControllerTest {
    private static final String SESSION = "Bearer directory-test";
    @Autowired MockMvc mvc;
    @MockitoBean ManagedChannel channel;
    @MockitoBean GatewayRpc gateway;
    private final AccountDirectoryGrpc.AccountDirectoryBlockingStub directory =
            mock(AccountDirectoryGrpc.AccountDirectoryBlockingStub.class);

    @BeforeEach
    void connect() {
        doReturn(directory)
                .when(gateway)
                .forSession(
                        any(AccountDirectoryGrpc.AccountDirectoryBlockingStub.class), eq(SESSION));
        doReturn(directory)
                .when(gateway)
                .forGateway(any(AccountDirectoryGrpc.AccountDirectoryBlockingStub.class));
    }

    @Test
    void anonymousResetCreatesNoTokenAndInvalidTicketIsUnauthorized() throws Exception {
        when(directory.requestPasswordReset(any())).thenReturn(Empty.getDefaultInstance());
        mvc.perform(
                        post("/auth/password-reset/requests")
                                .contentType(MediaType.APPLICATION_JSON)
                                .content("{\"loginId\":\"unknown\"}"))
                .andExpect(status().isAccepted())
                .andExpect(content().string(""));
        verify(directory)
                .requestPasswordReset(ResetRequest.newBuilder().setLoginId("unknown").build());
        when(directory.redeemTicket(any())).thenThrow(Status.UNAUTHENTICATED.asRuntimeException());
        mvc.perform(
                        post("/auth/password-reset/complete")
                                .contentType(MediaType.APPLICATION_JSON)
                                .content(
                                        "{\"token\":\"invalid\",\"newPassword\":\"password-value\"}"))
                .andExpect(status().isUnauthorized())
                .andExpect(jsonPath("$.code").value("AUTHENTICATION_REQUIRED"));
    }

    @Test
    void administratorIssuesUncacheableOneTimeInvitation() throws Exception {
        var expected =
                IssueTicketRequest.newBuilder()
                        .setPurpose(TicketPurpose.TICKET_PURPOSE_INVITE)
                        .setLoginId("student01")
                        .setUserId(12)
                        .build();
        when(directory.issueTicket(expected))
                .thenReturn(
                        IssuedTicket.newBuilder()
                                .setToken("test-only-ticket")
                                .setExpiresAt(1234)
                                .build());
        mvc.perform(
                        post("/admin/users/12/invitations")
                                .header("Authorization", SESSION)
                                .contentType(MediaType.APPLICATION_JSON)
                                .content("{\"loginId\":\"student01\"}"))
                .andExpect(status().isCreated())
                .andExpect(header().string("Cache-Control", "no-store"))
                .andExpect(jsonPath("$.token").value("test-only-ticket"));
    }

    @Test
    void selfProfileCannotSupplyAnotherUserAndNullClearsOnlyOneField() throws Exception {
        var q = PrivateChange.newBuilder().setExpectedRevision(0).setPhoneNumber("").build();
        when(directory.updatePrivateProfile(q))
                .thenReturn(PrivateProfile.newBuilder().setRevision(1).build());
        mvc.perform(
                        patch("/me/private-profile")
                                .header("Authorization", SESSION)
                                .contentType(MediaType.APPLICATION_JSON)
                                .content(
                                        "{\"userId\":11,\"expectedRevision\":0,\"phoneNumber\":null}"))
                .andExpect(status().isOk())
                .andExpect(jsonPath("$.revision").value(1));
        verify(directory).updatePrivateProfile(q);
    }

    @Test
    void bindingAndRevisionConflictsReachCorrectRoutes() throws Exception {
        var change =
                RoleBinding.newBuilder()
                        .setRoleId(4)
                        .setPermissionId(5)
                        .setExpectedRevision(2)
                        .setAssigned(false)
                        .build();
        when(directory.bindRolePermission(change)).thenThrow(Status.ABORTED.asRuntimeException());
        mvc.perform(
                        delete("/admin/roles/4/permissions/5")
                                .param("expectedRevision", "2")
                                .header("Authorization", SESSION))
                .andExpect(status().isConflict())
                .andExpect(jsonPath("$.code").value("REVISION_CONFLICT"));
        when(directory.listCatalog(
                        CatalogQuery.newBuilder().setKind(CatalogKind.CATALOG_KIND_ROLE).build()))
                .thenReturn(
                        CatalogPage.newBuilder()
                                .addItems(
                                        CatalogEntry.newBuilder()
                                                .setId(4)
                                                .setSystem(true)
                                                .setRevision(2))
                                .build());
        mvc.perform(get("/admin/roles").header("Authorization", SESSION))
                .andExpect(status().isOk())
                .andExpect(jsonPath("$.items[0].id").value(4));
    }

    @Test
    void listsServicePermissionsWithCursorAndRetainsInactiveEntries() throws Exception {
        var q = ServicePermissionsQuery.newBuilder().setServiceId(12).setAfterId(40).build();
        when(directory.listServicePermissions(q))
                .thenReturn(CatalogPage.newBuilder()
                        .addItems(CatalogEntry.newBuilder().setServiceId(12).setId(67)
                                .setCode("service.12.meals.publish").setName("식단 게시")
                                .setActive(false))
                        .setNextAfterId(67).build());
        mvc.perform(get("/admin/services/12/permissions").param("afterId", "40")
                        .header("Authorization", SESSION))
                .andExpect(status().isOk())
                .andExpect(header().string("Cache-Control", "no-store"))
                .andExpect(jsonPath("$.items[0].serviceId").value(12))
                .andExpect(jsonPath("$.items[0].id").value(67))
                .andExpect(jsonPath("$.items[0].code").value("service.12.meals.publish"))
                .andExpect(jsonPath("$.items[0].active").value(false))
                .andExpect(jsonPath("$.nextAfterId").value(67));
    }

    @Test
    void returnsEmptyPageForServiceWithNoRegisteredPermissions() throws Exception {
        var q = ServicePermissionsQuery.newBuilder().setServiceId(12).build();
        when(directory.listServicePermissions(q)).thenReturn(CatalogPage.getDefaultInstance());
        mvc.perform(get("/admin/services/12/permissions").header("Authorization", SESSION))
                .andExpect(status().isOk())
                .andExpect(jsonPath("$.items").isEmpty())
                .andExpect(jsonPath("$.nextAfterId").doesNotExist());
    }

    @Test
    void servicePermissionLookupRequiresAnAuthorizedSessionAndExistingService() throws Exception {
        doCallRealMethod().when(gateway).forSession(
                any(AccountDirectoryGrpc.AccountDirectoryBlockingStub.class), isNull());
        var endpoint = "/admin/services/12/permissions";
        mvc.perform(get(endpoint))
                .andExpect(status().isUnauthorized())
                .andExpect(jsonPath("$.code").value("AUTHENTICATION_REQUIRED"));
        mvc.perform(get(endpoint).param("afterId", "x").header("Authorization", SESSION))
                .andExpect(status().isBadRequest());
        verifyNoInteractions(directory);

        var q = ServicePermissionsQuery.newBuilder().setServiceId(12).build();
        when(directory.listServicePermissions(q))
                .thenThrow(Status.PERMISSION_DENIED.asRuntimeException())
                .thenThrow(Status.NOT_FOUND.asRuntimeException());
        mvc.perform(get(endpoint).header("Authorization", SESSION))
                .andExpect(status().isForbidden());
        mvc.perform(get(endpoint).header("Authorization", SESSION))
                .andExpect(status().isNotFound());
    }
}
