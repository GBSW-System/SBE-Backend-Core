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

/** 계정 디렉터리의 초대·복구, 개인정보 수정, 서비스별 권한 조회에 적용되는 HTTP 계약을 검증한다. */
@WebMvcTest(AccountDirectoryController.class)
@Import(WebSecurityConfig.class)
class AccountDirectoryControllerTest {
    /** 인증이 필요한 요청과 RPC 대역의 인자를 일치시키는 테스트용 Bearer 헤더다. */
    private static final String SESSION = "Bearer directory-test";
    /** 서블릿 컨테이너 없이 보안 필터와 컨트롤러에 HTTP 요청을 전달한다. */
    @Autowired MockMvc mvc;
    /** 실제 gRPC 연결을 열지 않고 스텁을 구성하기 위한 채널 대역이다. */
    @MockitoBean ManagedChannel channel;
    /** 호출자의 인증 헤더에 맞는 RPC 스텁을 돌려주는 게이트웨이 대역이다. */
    @MockitoBean GatewayRpc gateway;
    /** 계정 디렉터리 RPC의 응답과 오류를 재현하고 전달된 요청을 확인하는 대역이다. */
    private final AccountDirectoryGrpc.AccountDirectoryBlockingStub directory =
            mock(AccountDirectoryGrpc.AccountDirectoryBlockingStub.class);

    /** 로그인 전 게이트웨이 호출과 사용자 세션을 붙인 호출이 같은 디렉터리 대역에 연결되도록 설정한다. */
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

    /**
     * 익명 재설정 요청에 빈 202 응답을 보내고 잘못된 티켓으로 재설정을 완료하려 하면 401을 보내는지 확인한다.
     *
     * @throws Exception 테스트 요청을 MVC 필터와 컨트롤러에서 처리하는 중 예외가 발생한 경우
     */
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

    /**
     * 관리자가 발급한 초대 토큰을 생성 응답으로 반환하고 해당 응답의 캐싱을 금지하는지 확인한다.
     *
     * @throws Exception 테스트 요청을 MVC 필터와 컨트롤러에서 처리하는 중 예외가 발생한 경우
     */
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

    /**
     * 본인 개인정보 수정에서 대상 사용자를 세션으로 결정하고 명시적으로 비운 필드만 삭제하는지 확인한다.
     *
     * @throws Exception 테스트 요청을 MVC 필터와 컨트롤러에서 처리하는 중 예외가 발생한 경우
     */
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

    /**
     * 역할에서 권한을 회수할 때 리비전이 달라지면 409를 반환하고, 역할 목록 조회는 별도 RPC로 전달하는지 확인한다.
     *
     * @throws Exception 테스트 요청을 MVC 필터와 컨트롤러에서 처리하는 중 예외가 발생한 경우
     */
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

    /**
     * 서비스 ID와 페이지 커서를 RPC에 전달하고 비활성 권한도 응답 목록에 남기는지 확인한다.
     *
     * @throws Exception 테스트 요청을 MVC 필터와 컨트롤러에서 처리하는 중 예외가 발생한 경우
     */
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

    /**
     * 서비스의 등록 권한이 없을 때 빈 목록을 반환하고 다음 페이지 커서를 생략하는지 확인한다.
     *
     * @throws Exception 테스트 요청을 MVC 필터와 컨트롤러에서 처리하는 중 예외가 발생한 경우
     */
    @Test
    void returnsEmptyPageForServiceWithNoRegisteredPermissions() throws Exception {
        var q = ServicePermissionsQuery.newBuilder().setServiceId(12).build();
        when(directory.listServicePermissions(q)).thenReturn(CatalogPage.getDefaultInstance());
        mvc.perform(get("/admin/services/12/permissions").header("Authorization", SESSION))
                .andExpect(status().isOk())
                .andExpect(jsonPath("$.items").isEmpty())
                .andExpect(jsonPath("$.nextAfterId").doesNotExist());
    }

    /**
     * 권한 목록에서 세션 누락, 잘못된 커서, 권한 부족, 대상 서비스 부재를 각각 구분하는지 확인한다.
     *
     * @throws Exception 테스트 요청을 MVC 필터와 컨트롤러에서 처리하는 중 예외가 발생한 경우
     */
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
