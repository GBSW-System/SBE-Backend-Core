package com.mirukusora26.sbe.operations;

import com.mirukusora26.sbe.rpc.GatewayRpc;
import com.mirukusora26.sbe.web.WebSecurityConfig;
import com.mirukusora26.sbe.grpc.ports.v1.*;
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

import static org.mockito.Mockito.*;
import static org.springframework.test.web.servlet.request.MockMvcRequestBuilders.*;
import static org.springframework.test.web.servlet.result.MockMvcResultMatchers.*;

@WebMvcTest(ServicePortsController.class)
@Import(WebSecurityConfig.class)
class ServicePortsControllerTest {
    private static final String SERVICE = "/service-account/ports";
    private static final String ADMIN = "/admin/ops/ports";
    private static final String TOKEN = "Bearer test-port-reader";
    @Autowired MockMvc mvc;
    @MockitoBean ManagedChannel channel;
    @MockitoBean GatewayRpc gateway;
    private ServicePortsGrpc.ServicePortsBlockingStub rpc;

    @BeforeEach
    void setup() {
        rpc = mock(ServicePortsGrpc.ServicePortsBlockingStub.class);
        when(gateway.forSession(any(ServicePortsGrpc.ServicePortsBlockingStub.class), eq(TOKEN))).thenReturn(rpc);
    }

    private ServicePort port(String name, int port) {
        return ServicePort.newBuilder().setProtocol(name).setPort(port).build();
    }

    @Test
    void successfulReportAndWithdrawalDoNotAcceptOrRequireAServiceId() throws Exception {
        var report = ReportPortsRequest.newBuilder().setInstanceId("meal-1")
                .addPorts(port("http", 8091)).build();
        when(rpc.reportPorts(report)).thenReturn(PortLease.newBuilder().setExpiresAt(120).build());
        mvc.perform(put(SERVICE).header(HttpHeaders.AUTHORIZATION, TOKEN).contentType(MediaType.APPLICATION_JSON)
                        .content("{\"instanceId\":\"meal-1\",\"ports\":[{\"name\":\"http\",\"port\":8091}]}"))
                .andExpect(status().isOk()).andExpect(header().string(HttpHeaders.CACHE_CONTROL, "no-store"))
                .andExpect(jsonPath("$.expiresAt").value(120));
        var withdrawal = ReportPortsRequest.newBuilder().setInstanceId("meal-1").build();
        when(rpc.reportPorts(withdrawal)).thenReturn(PortLease.getDefaultInstance());
        mvc.perform(put(SERVICE).header(HttpHeaders.AUTHORIZATION, TOKEN).contentType(MediaType.APPLICATION_JSON)
                        .content("{\"instanceId\":\"meal-1\",\"ports\":[]}"))
                .andExpect(status().isOk()).andExpect(jsonPath("$.expiresAt").value(0));
        verify(rpc).reportPorts(report);
        verify(rpc).reportPorts(withdrawal);
    }

    @Test
    void bothReadersSeeAuthorizedInventoryAndTheActualLocalGatewayPort() throws Exception {
        var page = PortInventory.newBuilder().addCorePorts(port("grpc", 50051))
                .addCorePorts(port("postgresql", 5432))
                .addInstances(InstancePorts.newBuilder().setServiceId(9).setServiceCode("slbe")
                        .setInstanceId("meal-1").setExpiresAt(500).addPorts(port("http", 8091)))
                .setNextAfterId(23).build();
        for (var path : new String[]{ADMIN, SERVICE}) {
            var query = ListPortsRequest.newBuilder().setServiceCaller(SERVICE.equals(path)).setAfterId(10).build();
            when(rpc.listPorts(query)).thenReturn(page);
            mvc.perform(get(path).queryParam("afterId", "10").header(HttpHeaders.AUTHORIZATION, TOKEN)
                            .header("X-Forwarded-Port", "443").with(request -> {
                                request.setLocalPort(8800);
                                return request;
                            }))
                    .andExpect(status().isOk()).andExpect(header().string(HttpHeaders.CACHE_CONTROL, "no-store"))
                    .andExpect(jsonPath("$.corePorts[0].name").value("http"))
                    .andExpect(jsonPath("$.corePorts[0].port").value(8800))
                    .andExpect(jsonPath("$.corePorts[1].port").value(50051))
                    .andExpect(jsonPath("$.corePorts[2].port").value(5432))
                    .andExpect(jsonPath("$.instances[0].serviceCode").value("slbe"))
                    .andExpect(jsonPath("$.instances[0].ports[0].port").value(8091))
                    .andExpect(jsonPath("$.instances[0].expiresAt").value(500))
                    .andExpect(jsonPath("$.nextAfterId").value(23));
            verify(rpc).listPorts(query);
        }
    }

    @Test
    void invalidJsonPortOrInstanceOverrideNeverReachesCore() throws Exception {
        for (String body : new String[]{
                "{\"instanceId\":\"x\",\"ports\":[{\"name\":\"http\",\"port\":0}]}",
                "{\"instanceId\":\"x\",\"ports\":[{\"name\":\"http\",\"port\":65536}]}",
                "{\"instanceId\":\"x\",\"ports\":[{\"name\":\"http\",\"port\":80.1}]}",
                "{\"instanceId\":\"x\",\"ports\":[],\"serviceId\":12}",
                "{\"instanceId\":\"x\",\"ports\":[{\"name\":\"http\",\"port\":80,\"host\":\"host\"}]}"}) {
            mvc.perform(put(SERVICE).header(HttpHeaders.AUTHORIZATION, TOKEN)
                            .contentType(MediaType.APPLICATION_JSON).content(body))
                    .andExpect(status().isBadRequest()).andExpect(jsonPath("$.code").value("INVALID_ARGUMENT"));
        }
        mvc.perform(get(ADMIN).header(HttpHeaders.AUTHORIZATION, TOKEN).queryParam("afterId", "-1"))
                .andExpect(status().isBadRequest());
        verifyNoInteractions(rpc);
    }

    @Test
    void failuresReturn401403And409WithoutInventories() throws Exception {
        when(gateway.forSession(any(ServicePortsGrpc.ServicePortsBlockingStub.class), isNull()))
                .thenThrow(Status.UNAUTHENTICATED.asRuntimeException());
        mvc.perform(get(ADMIN)).andExpect(status().isUnauthorized())
                .andExpect(header().string(HttpHeaders.WWW_AUTHENTICATE, "Bearer"));
        when(rpc.listPorts(any())).thenThrow(Status.PERMISSION_DENIED.asRuntimeException());
        mvc.perform(get(SERVICE).header(HttpHeaders.AUTHORIZATION, TOKEN))
                .andExpect(status().isForbidden()).andExpect(jsonPath("$.instances").doesNotExist());
        when(rpc.reportPorts(any())).thenThrow(Status.ALREADY_EXISTS.asRuntimeException());
        mvc.perform(put(SERVICE).header(HttpHeaders.AUTHORIZATION, TOKEN).contentType(MediaType.APPLICATION_JSON)
                        .content("{\"instanceId\":\"meal-1\",\"ports\":[{\"name\":\"http\",\"port\":443}]}"))
                .andExpect(status().isConflict()).andExpect(jsonPath("$.code").value("PORT_INSTANCE_IN_USE"));
    }
}
