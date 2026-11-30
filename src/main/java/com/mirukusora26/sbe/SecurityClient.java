package com.mirukusora26.sbe;

import com.mirukusora26.sbe.grpc.security.v1.*;
import io.grpc.ManagedChannel;
import org.springframework.stereotype.Service;

@Service
class SecurityClient {
    private final AuthenticationGrpc.AuthenticationBlockingStub auth;
    private final AccessAdministrationGrpc.AccessAdministrationBlockingStub admin;
    private final GatewayRpc gateway;

    SecurityClient(ManagedChannel channel, GatewayRpc gateway) {
        this.auth = AuthenticationGrpc.newBlockingStub(channel);
        this.admin = AccessAdministrationGrpc.newBlockingStub(channel);
        this.gateway = gateway;
    }

    LoginResponse login(String loginId, String password) {
        var request = LoginRequest.newBuilder().setLoginId(loginId).setPassword(password).build();
        return gateway.forGateway(auth).login(request);
    }

    void logout(String bearer) {
        gateway.forSession(auth, bearer).logout(LogoutRequest.getDefaultInstance());
    }

    void setRole(long userId, long roleId, boolean assigned, String bearer) {
        var request = SetUserRoleRequest.newBuilder()
                .setUserId(userId).setRoleId(roleId).setAssigned(assigned).build();
        gateway.forSession(admin, bearer).setUserRole(request);
    }

    void setPermission(long userId, long permissionId, PermissionOverride effect, String bearer) {
        var request = SetUserPermissionRequest.newBuilder()
                .setUserId(userId).setPermissionId(permissionId).setEffect(effect).build();
        gateway.forSession(admin, bearer).setUserPermission(request);
    }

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
