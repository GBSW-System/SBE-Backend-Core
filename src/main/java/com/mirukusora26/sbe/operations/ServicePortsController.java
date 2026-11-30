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

@RestController
public class ServicePortsController {
    private static final String ADMIN_PORTS = "/admin/ops/ports";
    private static final String SERVICE_PORTS = "/service-account/ports";
    private final GatewayRpc gateway;
    private final ServicePortsGrpc.ServicePortsBlockingStub stub;

    ServicePortsController(ManagedChannel channel, GatewayRpc gateway) {
        this.gateway = gateway;
        this.stub = ServicePortsGrpc.newBlockingStub(channel);
    }

    public static RequestMatcher[] readMatchers() {
        var paths = PathPatternRequestMatcher.withDefaults();
        return new RequestMatcher[]{paths.matcher(HttpMethod.GET, ADMIN_PORTS), paths.matcher(HttpMethod.GET, SERVICE_PORTS)};
    }

    public static RequestMatcher[] writeMatchers() {
        return new RequestMatcher[]{PathPatternRequestMatcher.withDefaults().matcher(HttpMethod.PUT, SERVICE_PORTS)};
    }

    record Port(String name, int port) {
        static Port from(ServicePort endpoint) {
            return new Port(endpoint.getProtocol(), endpoint.getPort());
        }
    }

    record Instance(long serviceId, String serviceCode, String instanceId, List<Port> ports, long expiresAt) {
        static Instance from(InstancePorts instance) {
            return new Instance(instance.getServiceId(), instance.getServiceCode(), instance.getInstanceId(),
                    instance.getPortsList().stream().map(Port::from).toList(), instance.getExpiresAt());
        }
    }

    record Inventory(List<Port> corePorts, List<Instance> instances, Long nextAfterId) {}
    record Lease(long expiresAt) {}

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

    @GetMapping(ADMIN_PORTS)
    ResponseEntity<Inventory> allInstances(@RequestHeader(value = HttpHeaders.AUTHORIZATION, required = false) String bearer,
            @RequestParam(required = false) Long afterId, HttpServletRequest http) {
        return inventory(bearer, false, afterId, http.getLocalPort());
    }

    @GetMapping(SERVICE_PORTS)
    ResponseEntity<Inventory> serviceInventory(@RequestHeader(value = HttpHeaders.AUTHORIZATION, required = false) String bearer,
            @RequestParam(required = false) Long afterId, HttpServletRequest http) {
        return inventory(bearer, true, afterId, http.getLocalPort());
    }

    private ResponseEntity<Inventory> inventory(String bearer, boolean serviceCaller, Long afterId, int localPort) {
        var caller = gateway.forSession(stub, bearer);
        var query = ListPortsRequest.newBuilder().setServiceCaller(serviceCaller);
        if (afterId != null) {
            if (afterId <= 0) throw Status.INVALID_ARGUMENT.asRuntimeException();
            query.setAfterId(afterId);
        }
        var page = caller.listPorts(query.build());
        var corePorts = new ArrayList<Port>();
        // 프록시의 공개 포트와 실제 게이트웨이 리스너 포트가 다를 수 있다.
        corePorts.add(new Port("http", localPort));
        page.getCorePortsList().stream().map(Port::from).forEach(corePorts::add);
        var result = new Inventory(corePorts, page.getInstancesList().stream().map(Instance::from).toList(),
                page.hasNextAfterId() ? page.getNextAfterId() : null);
        return ResponseEntity.ok().cacheControl(CacheControl.noStore()).body(result);
    }

    @ExceptionHandler(StatusRuntimeException.class)
    ResponseEntity<ApiError> rpcError(StatusRuntimeException e) {
        if (e.getStatus().getCode() == Status.Code.ALREADY_EXISTS) {
            return ApiError.response(HttpStatus.CONFLICT, "PORT_INSTANCE_IN_USE");
        }
        return ApiError.fromGrpc(e, "RESOURCE_NOT_FOUND", "PORT_INVENTORY_CONFLICT");
    }

    @ExceptionHandler({HttpMessageNotReadableException.class, MethodArgumentTypeMismatchException.class})
    ResponseEntity<ApiError> malformed() {
        return ApiError.response(HttpStatus.BAD_REQUEST, "INVALID_ARGUMENT");
    }
}
