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

/** 인스턴스의 포트 임대 보고·철회와 관리자 및 서비스 계정의 포트 조회 계약을 검증한다. */
@WebMvcTest(ServicePortsController.class)
@Import(WebSecurityConfig.class)
class ServicePortsControllerTest {
    /** 서비스 계정에 허용된 포트 보고 및 조회 경로다. */
    private static final String SERVICE = "/service-account/ports";
    /** 관리자가 서비스별 포트 목록을 조회하는 경로다. */
    private static final String ADMIN = "/admin/ops/ports";
    /** 인증이 필요한 요청과 RPC 대역의 인자를 일치시키는 테스트용 Bearer 헤더다. */
    private static final String TOKEN = "Bearer test-port-reader";
    /** 서블릿 컨테이너 없이 보안 필터와 컨트롤러에 HTTP 요청을 전달한다. */
    @Autowired MockMvc mvc;
    /** 실제 gRPC 연결을 열지 않고 스텁을 구성하기 위한 채널 대역이다. */
    @MockitoBean ManagedChannel channel;
    /** 호출자의 인증 헤더에 맞는 RPC 스텁을 돌려주는 게이트웨이 대역이다. */
    @MockitoBean GatewayRpc gateway;
    /** 포트 임대 RPC의 응답과 오류를 재현하고 전달된 요청을 확인하는 대역이다. */
    private ServicePortsGrpc.ServicePortsBlockingStub rpc;

    /** 포트 임대 요청의 인증 헤더가 맞을 때 해당 RPC 스텁을 돌려주도록 설정한다. */
    @BeforeEach
    void setup() {
        rpc = mock(ServicePortsGrpc.ServicePortsBlockingStub.class);
        when(gateway.forSession(any(ServicePortsGrpc.ServicePortsBlockingStub.class), eq(TOKEN))).thenReturn(rpc);
    }

    /**
     * 포트 목록과 보고 응답의 테스트 데이터로 사용할 프로토콜 이름·포트 번호 쌍을 만든다.
     *
     * @param name 응답에 표시할 프로토콜 이름
     * @param port 해당 프로토콜의 수신 포트 번호
     * @return gRPC 포트 목록에 넣을 테스트 메시지
     */
    private ServicePort port(String name, int port) {
        return ServicePort.newBuilder().setProtocol(name).setPort(port).build();
    }

    /**
     * 포트 보고와 철회 모두 서비스 계정으로 소유자를 정하며 빈 포트 목록이 임대 철회로 전달되는지 확인한다.
     *
     * @throws Exception 테스트 요청을 MVC 필터와 컨트롤러에서 처리하는 중 예외가 발생한 경우
     */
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

    /**
     * 관리자와 서비스 조회 모두 실제 게이트웨이 포트를 포함하고 전달받은 프록시 포트 헤더는 무시하는지 확인한다.
     *
     * @throws Exception 테스트 요청을 MVC 필터와 컨트롤러에서 처리하는 중 예외가 발생한 경우
     */
    @Test
    void bothReadersSeeAuthorizedInventoryAndTheActualLocalGatewayPort() throws Exception {
        var page = PortInventory.newBuilder().addCorePorts(port("grpc", 50051))
                .addCorePorts(port("postgresql", 5432))
                .addInstances(InstancePorts.newBuilder().setServiceId(9).setServiceCode("slbe")
                        .setInstanceId("meal-1").setExpiresAt(500).addPorts(port("http", 8091)))
                .setNextAfterId(23).build();
        for (var path : new String[]{ADMIN, SERVICE}) {
            // 같은 포트 목록을 조회해도 코어가 적용할 권한은 관리자 경로와 서비스 계정 경로에서 다르다.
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

    /**
     * 범위 밖·소수 포트, 허용하지 않는 필드와 잘못된 조회 커서를 코어 호출 전에 거절하는지 확인한다.
     *
     * @throws Exception 테스트 요청을 MVC 필터와 컨트롤러에서 처리하는 중 예외가 발생한 경우
     */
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

    /**
     * 인증·권한·인스턴스 충돌을 각각 401·403·409로 변환하며 오류 응답에 포트 목록이 노출되지 않는지 확인한다.
     *
     * @throws Exception 테스트 요청을 MVC 필터와 컨트롤러에서 처리하는 중 예외가 발생한 경우
     */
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
