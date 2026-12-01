package com.mirukusora26.sbe.access;

import com.mirukusora26.sbe.rpc.GatewayRpc;
import com.mirukusora26.sbe.grpc.security.v1.*;
import io.grpc.ManagedChannel;
import org.springframework.stereotype.Service;

/** 인증 및 권한 관리 스텁으로 로그인·로그아웃, 역할 부여와 권한 감사를 호출한다. */
@Service
class SecurityClient {
    /** 로그인과 로그아웃을 처리하는 인증 RPC 스텁이다. */
    private final AuthenticationGrpc.AuthenticationBlockingStub auth;
    /** 사용자별 권한 변경과 감사 조회에 사용하는 관리 RPC 스텁이다. */
    private final AccessAdministrationGrpc.AccessAdministrationBlockingStub admin;
    /** 호출마다 인증 헤더와 추적 ID를 붙이고 제한 시간을 설정한다. */
    private final GatewayRpc gateway;

    /**
     * 공유 gRPC 채널로 인증과 권한 관리 스텁을 만들고 호출에 필요한 의존성을 연결한다.
     *
     * @param channel Rust gRPC 서버에 연결된 공유 채널
     * @param gateway 인증 헤더·추적 ID·제한 시간을 붙이는 공통 RPC 구성 요소
     */
    SecurityClient(ManagedChannel channel, GatewayRpc gateway) {
        this.auth = AuthenticationGrpc.newBlockingStub(channel);
        this.admin = AccessAdministrationGrpc.newBlockingStub(channel);
        this.gateway = gateway;
    }

    /**
     * 게이트웨이 자격 증명으로 로그인 ID와 비밀번호를 Rust 인증 서비스에 전달한다.
     *
     * @param loginId 로그인에 사용하는 계정 식별 문자열
     * @param password 인증 서비스가 검증할 비밀번호
     * @return 발급된 세션과 만료 시각을 담은 로그인 응답
     */
    LoginResponse login(String loginId, String password, String remoteAddress) {
        var request = LoginRequest.newBuilder().setLoginId(loginId).setPassword(password).build();
        var metadata = new io.grpc.Metadata();
        if (remoteAddress != null) {
            metadata.put(io.grpc.Metadata.Key.of("x-login-source", io.grpc.Metadata.ASCII_STRING_MARSHALLER), remoteAddress);
        }
        return gateway.forGateway(auth).withInterceptors(io.grpc.stub.MetadataUtils.newAttachHeadersInterceptor(metadata)).login(request);
    }

    /**
     * 전달된 Bearer 세션의 로그아웃을 코어에 요청한다.
     *
     * @param bearer 호출자가 보낸 Authorization 헤더 값
     */
    void logout(String bearer) {
        gateway.forSession(auth, bearer).logout(LogoutRequest.getDefaultInstance());
    }

    /**
     * 대상 사용자의 역할을 부여하거나 회수하고 선택적 만료 시각을 전달한다.
     *
     * @param userId 대상 사용자 ID
     * @param roleId 대상 역할 ID
     * @param assigned true이면 역할 부여, false이면 회수
     * @param expiresAtUnixSeconds 유효기간이 끝나는 시각
     * @param bearer 호출자가 보낸 Authorization 헤더 값
     */
    void setRole(long userId, long roleId, boolean assigned, Long expiresAtUnixSeconds, String bearer) {
        var request = SetUserRoleRequest.newBuilder()
                .setUserId(userId).setRoleId(roleId).setAssigned(assigned);
        if (expiresAtUnixSeconds != null) request.setExpiresAtUnixSeconds(expiresAtUnixSeconds);
        gateway.forSession(admin, bearer).setUserRole(request.build());
    }

    /**
     * 사용자별 권한 재정의의 효과와 만료 시각을 코어에 전달한다.
     *
     * @param userId 대상 사용자 ID
     * @param permissionId 대상 권한 ID
     * @param effect 사용자에게 직접 적용할 권한 효과
     * @param expiresAtUnixSeconds 유효기간이 끝나는 시각
     * @param bearer 호출자가 보낸 Authorization 헤더 값
     */
    void setPermission(long userId, long permissionId, PermissionOverride effect, Long expiresAtUnixSeconds, String bearer) {
        var request = SetUserPermissionRequest.newBuilder()
                .setUserId(userId).setPermissionId(permissionId).setEffect(effect);
        if (expiresAtUnixSeconds != null) request.setExpiresAtUnixSeconds(expiresAtUnixSeconds);
        gateway.forSession(admin, bearer).setUserPermission(request.build());
    }

    /**
     * 대상 사용자에 대한 권한 변경 감사를 커서로 조회한다.
     *
     * @param userId 대상 사용자 ID
     * @param beforeId 이 ID보다 앞선 기록을 조회하기 위한 커서
     * @param bearer 호출자가 보낸 Authorization 헤더 값
     * @return 권한 변경 감사 기록과 다음 조회 위치
     */
    ListAccessAuditResponse listAudit(Long userId, Long beforeId, String bearer) {
        var request = ListAccessAuditRequest.newBuilder();
        if (userId != null) {
            request.setUserId(userId);
        }
        if (beforeId != null) {
            request.setBeforeId(beforeId);
        }
        return gateway.forSession(admin, bearer).listAccessAudit(request.build());
    }
}
