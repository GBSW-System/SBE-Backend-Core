package com.mirukusora26.sbe.registry;

import com.mirukusora26.sbe.rpc.GatewayRpc;
import com.google.protobuf.Empty;
import com.mirukusora26.sbe.grpc.services.v1.*;
import io.grpc.ManagedChannel;
import org.springframework.stereotype.Service;

@Service
class SchoolServiceClient {
    private final SchoolServicesGrpc.SchoolServicesBlockingStub stub;
    private final GatewayRpc gateway;

    SchoolServiceClient(ManagedChannel channel, GatewayRpc gateway) {
        this.stub = SchoolServicesGrpc.newBlockingStub(channel);
        this.gateway = gateway;
    }

    ServiceInfo register(RegisterServiceRequest request, String bearer) {
        return gateway.forSession(stub, bearer).registerService(request);
    }

    ServiceInfo get(long id, String bearer) {
        return gateway.forSession(stub, bearer).getService(ServiceId.newBuilder().setId(id).build());
    }

    ServiceInfo status(SetServiceStatusRequest request, String bearer) {
        return gateway.forSession(stub, bearer).setServiceStatus(request);
    }

    IssuedServiceAccount issue(IssueServiceAccountRequest request, String bearer) {
        return gateway.forSession(stub, bearer).issueServiceAccount(request);
    }

    void revoke(long serviceId, long accountId, String bearer) {
        var request = RevokeServiceAccountRequest.newBuilder().setServiceId(serviceId).setAccountId(accountId).build();
        gateway.forSession(stub, bearer).revokeServiceAccount(request);
    }

    OwnConfiguration ownConfiguration(String bearer) {
        return gateway.forSession(stub, bearer).getOwnConfiguration(Empty.getDefaultInstance());
    }
}
