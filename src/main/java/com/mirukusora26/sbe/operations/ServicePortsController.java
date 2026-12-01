package com.mirukusora26.sbe.operations;

import com.mirukusora26.sbe.rpc.GatewayRpc;
import com.mirukusora26.sbe.web.ApiError;
import com.mirukusora26.sbe.grpc.ports.v1.InstancePorts;
import com.mirukusora26.sbe.grpc.ports.v1.ListPortsRequest;
import com.mirukusora26.sbe.grpc.ports.v1.ReportPortsRequest;
import com.mirukusora26.sbe.grpc.ports.v1.ServicePort;
import com.mirukusora26.sbe.grpc.ports.v1.ServicePortsGrpc;
import io.grpc.ManagedChannel;
import io.grpc.Status;
import io.grpc.StatusRuntimeException;
import jakarta.servlet.http.HttpServletRequest;
import java.util.ArrayList;
import java.util.List;
import org.springframework.http.CacheControl;
import org.springframework.http.HttpHeaders;
import org.springframework.http.HttpMethod;
import org.springframework.http.HttpStatus;
import org.springframework.http.ResponseEntity;
import org.springframework.http.converter.HttpMessageNotReadableException;
import org.springframework.security.web.servlet.util.matcher.PathPatternRequestMatcher;
import org.springframework.security.web.util.matcher.RequestMatcher;
import org.springframework.web.bind.annotation.*;
import org.springframework.web.method.annotation.MethodArgumentTypeMismatchException;
import tools.jackson.databind.node.ObjectNode;

/** 서브 서비스가 실제 사용 중인 포트를 보고하고 관리자와 서비스 계정이 포트 목록을 조회하게 한다. */
@RestController
public class ServicePortsController {
    /** 운영 권한을 가진 사용자가 포트 목록을 확인하는 경로. */
    private static final String ADMIN_PORTS = "/admin/ops/ports";
    /** 서비스 계정이 포트를 보고하고 조회하는 경로. */
    private static final String SERVICE_PORTS = "/service-account/ports";
    /** 호출마다 인증 헤더와 추적 ID를 붙이고 제한 시간을 설정한다. */
    private final GatewayRpc gateway;
    /** Rust의 해당 도메인 RPC를 호출할 기본 블로킹 스텁이다. */
    private final ServicePortsGrpc.ServicePortsBlockingStub stub;

    /**
     * 공유 gRPC 채널로 서비스 포트 스텁을 만들고 호출에 필요한 의존성을 연결한다.
     *
     * @param channel Rust gRPC 서버에 연결된 공유 채널
     * @param gateway 인증 헤더·추적 ID·제한 시간을 붙이는 공통 RPC 구성 요소
     */
    ServicePortsController(ManagedChannel channel, GatewayRpc gateway) {
        this.gateway = gateway;
        this.stub = ServicePortsGrpc.newBlockingStub(channel);
    }

    /**
     * Spring Security가 이 도메인의 조회 요청을 식별할 HTTP 메서드와 경로를 모은다.
     *
     * @return 허용할 조회 요청 매처 목록
     */
    public static RequestMatcher[] readMatchers() {
        var paths = PathPatternRequestMatcher.withDefaults();
        return new RequestMatcher[]{paths.matcher(HttpMethod.GET, ADMIN_PORTS), paths.matcher(HttpMethod.GET, SERVICE_PORTS)};
    }

    /**
     * CSRF 예외 및 접근 규칙에 등록할 이 도메인의 변경 요청 경로를 지정한다.
     *
     * @return 메서드와 경로를 함께 검사하는 요청 매처 목록
     */
    public static RequestMatcher[] writeMatchers() {
        return new RequestMatcher[]{PathPatternRequestMatcher.withDefaults().matcher(HttpMethod.PUT, SERVICE_PORTS)};
    }

    /**
     * 포트의 용도와 실제 TCP 포트 번호를 함께 표시한다.
     *
     * @param name http·grpc 등 포트의 용도
     * @param port TCP 포트 번호
     */
    record Port(String name, int port) {
        /**
         * 코어 응답에서 HTTP로 공개할 이름과 포트 번호 필드를 옮긴다.
         *
         * @param endpoint 코어가 보고한 포트 메시지
         * @return 이름과 포트 번호를 담은 HTTP 응답 모델
         */
        static Port from(ServicePort endpoint) {
            return new Port(endpoint.getProtocol(), endpoint.getPort());
        }
    }

    /**
     * 하나의 서비스 인스턴스가 보고한 포트 목록과 보고 유효 시각이다.
     *
     * @param serviceId 대상 서비스 ID
     * @param serviceCode 서비스 등록 시 정한 고유 코드
     * @param instanceId 배포된 서비스 인스턴스의 식별자
     * @param ports 인스턴스가 사용한다고 보고한 포트 목록
     * @param expiresAt 유효기간이 끝나는 시각
     */
    record Instance(long serviceId, String serviceCode, String instanceId, List<Port> ports, long expiresAt) {
        /**
         * 코어 응답에서 HTTP로 공개할 서비스 인스턴스와 사용 포트 필드를 옮긴다.
         *
         * @param instance 코어가 반환한 서비스 인스턴스 정보
         * @return 서비스 인스턴스와 사용 포트를 담은 HTTP 응답 모델
         */
        static Instance from(InstancePorts instance) {
            return new Instance(instance.getServiceId(), instance.getServiceCode(), instance.getInstanceId(),
                    instance.getPortsList().stream().map(Port::from).toList(), instance.getExpiresAt());
        }
    }

    /**
     * 코어 포트와 활성 인스턴스 페이지를 묶은 응답이다.
     *
     * @param corePorts 게이트웨이와 Rust·PostgreSQL의 포트 목록
     * @param instances 포트를 보고한 서비스 인스턴스 목록
     * @param nextAfterId 다음 페이지를 요청할 시작 커서. 마지막 페이지이면 null
     */
    record Inventory(List<Port> corePorts, List<Instance> instances, Long nextAfterId) {}
    /**
     * 포트 보고가 유효한 마지막 시각이다. 철회한 보고는 0을 돌려준다.
     *
     * @param expiresAt 유효기간이 끝나는 시각
     */
    record Lease(long expiresAt) {}

    /**
     * 서비스 계정 자격 증명으로 한 인스턴스의 포트 목록을 교체한다. 빈 목록은 기존 보고를 철회한다.
     *
     * @param bearer 호출자가 보낸 Authorization 헤더 값
     * @param body {@code instanceId}, {@code ports} 값을 읽을 JSON 본문
     * @return 코어가 확인한 포트 임대 만료 시각
     */
    @PutMapping(value = SERVICE_PORTS, consumes = "application/json")
    ResponseEntity<Lease> report(@RequestHeader(value = HttpHeaders.AUTHORIZATION, required = false) String bearer,
            @RequestBody ObjectNode body) {
        var caller = gateway.forSession(stub, bearer);
        var id = body.path("instanceId");
        var ports = body.path("ports");
        if (body.size() != 2 || !id.isString() || !ports.isArray() || ports.size() > 16) {
            throw Status.INVALID_ARGUMENT.asRuntimeException();
        }

        var report = ReportPortsRequest.newBuilder().setInstanceId(id.stringValue());
        for (var endpoint : ports) {
            var name = endpoint.path("name");
            var port = endpoint.path("port");
            if (!endpoint.isObject() || endpoint.size() != 2 || !name.isString()
                    || !port.isIntegralNumber() || !port.canConvertToInt()
                    || port.intValue() < 1 || port.intValue() > 65535) {
                throw Status.INVALID_ARGUMENT.asRuntimeException();
            }
            report.addPorts(ServicePort.newBuilder().setProtocol(name.stringValue()).setPort(port.intValue()));
        }
        var lease = caller.reportPorts(report.build());
        return ResponseEntity.ok().cacheControl(CacheControl.noStore()).body(new Lease(lease.getExpiresAt()));
    }

    /**
     * 관리자용 권한 검사로 코어와 활성 서비스 인스턴스의 포트를 조회한다.
     *
     * @param bearer 호출자가 보낸 Authorization 헤더 값
     * @param afterId 직전 페이지의 마지막 ID 다음부터 조회하는 커서
     * @param http 실제 수신 포트를 확인할 HTTP 요청
     * @return 관리자에게 허용된 포트 목록 페이지
     */
    @GetMapping(ADMIN_PORTS)
    ResponseEntity<Inventory> allInstances(@RequestHeader(value = HttpHeaders.AUTHORIZATION, required = false) String bearer,
            @RequestParam(required = false) Long afterId, HttpServletRequest http) {
        return inventory(bearer, false, afterId, http.getLocalPort(), http.isSecure());
    }

    /**
     * 서비스 계정의 포트 조회 권한으로 인벤토리를 요청한다.
     *
     * @param bearer 호출자가 보낸 Authorization 헤더 값
     * @param afterId 직전 페이지의 마지막 ID 다음부터 조회하는 커서
     * @param http 실제 수신 포트를 확인할 HTTP 요청
     * @return 서비스 계정에 허용된 포트 목록 페이지
     */
    @GetMapping(SERVICE_PORTS)
    ResponseEntity<Inventory> serviceInventory(@RequestHeader(value = HttpHeaders.AUTHORIZATION, required = false) String bearer,
            @RequestParam(required = false) Long afterId, HttpServletRequest http) {
        return inventory(bearer, true, afterId, http.getLocalPort(), http.isSecure());
    }

    /**
     * 코어가 반환한 목록에 게이트웨이가 실제 수신한 로컬 HTTP 포트를 더한다.
     *
     * @param bearer 호출자가 보낸 Authorization 헤더 값
     * @param serviceCaller 서비스 계정의 조회 권한을 적용할지 여부
     * @param afterId 직전 페이지의 마지막 ID 다음부터 조회하는 커서
     * @param localPort 프록시 전달 헤더와 독립적인 게이트웨이 수신 포트
     * @return 코어 포트와 활성 인스턴스의 포트 및 다음 커서
     */
    private ResponseEntity<Inventory> inventory(String bearer, boolean serviceCaller, Long afterId, int localPort, boolean secure) {
        var caller = gateway.forSession(stub, bearer);
        var query = ListPortsRequest.newBuilder().setServiceCaller(serviceCaller);
        if (afterId != null) {
            if (afterId <= 0) throw Status.INVALID_ARGUMENT.asRuntimeException();
            query.setAfterId(afterId);
        }
        var page = caller.listPorts(query.build());
        var corePorts = new ArrayList<Port>();
        // 프록시의 공개 포트와 실제 게이트웨이 리스너 포트가 다를 수 있다.
        corePorts.add(new Port(secure ? "https" : "http", localPort));
        page.getCorePortsList().stream().map(Port::from).forEach(corePorts::add);
        var result = new Inventory(corePorts, page.getInstancesList().stream().map(Instance::from).toList(),
                page.hasNextAfterId() ? page.getNextAfterId() : null);
        return ResponseEntity.ok().cacheControl(CacheControl.noStore()).body(result);
    }

    /**
     * Rust의 gRPC 상태를 이 API의 HTTP 상태와 공개 오류 코드로 변환한다.
     *
     * @param e Rust 호출에서 전달된 상태 예외
     * @return 공개 오류 코드와 요청 추적 ID를 담은 응답
     */
    @ExceptionHandler(StatusRuntimeException.class)
    ResponseEntity<ApiError> rpcError(StatusRuntimeException e) {
        if (e.getStatus().getCode() == Status.Code.ALREADY_EXISTS) {
            return ApiError.response(HttpStatus.CONFLICT, "PORT_INSTANCE_IN_USE");
        }
        return ApiError.fromGrpc(e, "RESOURCE_NOT_FOUND", "PORT_INVENTORY_CONFLICT");
    }

    /**
     * 이 API에서 해석할 수 없는 요청을 잘못된 입력으로 처리한다.
     *
     * @return 잘못된 요청을 나타내는 HTTP 400 응답
     */
    @ExceptionHandler({HttpMessageNotReadableException.class, MethodArgumentTypeMismatchException.class})
    ResponseEntity<ApiError> malformed() {
        return ApiError.response(HttpStatus.BAD_REQUEST, "INVALID_ARGUMENT");
    }
}
