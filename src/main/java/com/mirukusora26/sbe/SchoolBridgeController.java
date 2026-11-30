package com.mirukusora26.sbe;

import com.google.protobuf.Empty;
import com.mirukusora26.sbe.grpc.bridge.v1.*;
import io.grpc.ManagedChannel;
import io.grpc.Status;
import io.grpc.StatusRuntimeException;
import org.springframework.http.CacheControl;
import org.springframework.http.HttpStatus;
import org.springframework.http.ResponseEntity;
import org.springframework.http.converter.HttpMessageNotReadableException;
import org.springframework.security.web.servlet.util.matcher.PathPatternRequestMatcher;
import org.springframework.security.web.util.matcher.RequestMatcher;
import org.springframework.web.bind.annotation.*;
import org.springframework.web.method.annotation.MethodArgumentTypeMismatchException;
import tools.jackson.databind.JsonNode;
import tools.jackson.databind.json.JsonMapper;
import tools.jackson.databind.node.ObjectNode;

import static org.springframework.http.HttpMethod.*;

@RestController
class SchoolBridgeController {
    private static final String SCOPES = "/admin/services/{serviceId}/roster-scopes";
    private static final String SCOPE = SCOPES + "/{classId}";
    private static final String SNAPSHOTS = "/service-account/roster/snapshots";
    private static final String ROWS = SNAPSHOTS + "/{snapshotId}";
    private static final String CHANGES = ROWS + "/changes";
    private static final String DELEGATE = "/me/delegations";
    private static final String RESOLVE = "/service-account/delegations/resolve";
    private static final String ROSTER = "/service-account/delegations/roster";
    private final SchoolBridgeGrpc.SchoolBridgeBlockingStub stub;
    private final GatewayRpc gateway;
    private final JsonMapper json;

    SchoolBridgeController(ManagedChannel channel, GatewayRpc gateway, JsonMapper json) {
        this.stub = SchoolBridgeGrpc.newBlockingStub(channel);
        this.gateway = gateway;
        this.json = json;
    }
    static RequestMatcher[] readMatchers() {
        var p = PathPatternRequestMatcher.withDefaults();
        return new RequestMatcher[]{p.matcher(GET, SCOPES),p.matcher(GET, ROWS),p.matcher(GET, CHANGES)};
    }
    static RequestMatcher[] writeMatchers() {
        var p = PathPatternRequestMatcher.withDefaults();
        return new RequestMatcher[]{p.matcher(PUT,SCOPE),p.matcher(DELETE,SCOPE),p.matcher(POST,SNAPSHOTS),
                p.matcher(POST,DELEGATE),p.matcher(POST,RESOLVE),p.matcher(POST,ROSTER)};
    }
    private static <T> ResponseEntity<T> ok(T body) { return ResponseEntity.ok().cacheControl(CacheControl.noStore()).body(body); }
    private static long number(ObjectNode body, String key) {
        var v=body.get(key);
        if(v==null || !v.isIntegralNumber() || !v.canConvertToLong()) throw Status.INVALID_ARGUMENT.asRuntimeException();
        return v.longValue();
    }
    private static String string(ObjectNode body,String key) {
        var v=body.get(key);
        if(v==null || !v.isString()) throw Status.INVALID_ARGUMENT.asRuntimeException();
        return v.stringValue();
    }
    @GetMapping(SCOPES)
    ResponseEntity<ObjectNode> scopes(@RequestHeader(value="Authorization",required=false) String bearer,
            @PathVariable long serviceId,@RequestParam(defaultValue="0") long afterClassId){
        var page=gateway.forSession(stub,bearer).listRosterScopes(ScopeListRequest.newBuilder()
                .setServiceId(serviceId).setAfterClassId(afterClassId).build());
        var out=json.createObjectNode().put("revision",page.getRevision()).put("hasMore",page.getHasMore());
        var ids=out.putArray("classIds");page.getClassIdsList().forEach(id -> ids.add(id.longValue()));
        return ok(out);
    }
    private ResponseEntity<ObjectNode> set(String bearer,long service,long cls,long expected,boolean grant){
        var v=gateway.forSession(stub,bearer).setRosterScope(RosterScope.newBuilder().setServiceId(service)
                .setClassId(cls).setGranted(grant).setExpectedRevision(expected).build());
        return ok(json.createObjectNode().put("revision",v.getRevision()));
    }
    @PutMapping(SCOPE)
    ResponseEntity<ObjectNode> grant(@RequestHeader(value="Authorization",required=false) String bearer,
            @PathVariable long serviceId,@PathVariable long classId,@RequestBody ObjectNode body){
        return set(bearer,serviceId,classId,number(body,"expectedRevision"),true);
    }
    @DeleteMapping(SCOPE)
    ResponseEntity<ObjectNode> revoke(@RequestHeader(value="Authorization",required=false) String bearer,
            @PathVariable long serviceId,@PathVariable long classId,@RequestParam long expectedRevision){
        return set(bearer,serviceId,classId,expectedRevision,false);
    }
    @PostMapping(SNAPSHOTS)
    ResponseEntity<ObjectNode> start(@RequestHeader(value="Authorization",required=false) String bearer){
        var value=gateway.forSession(stub,bearer).startSnapshot(Empty.getDefaultInstance());
        return ok(json.createObjectNode().put("snapshotId",value.getSnapshotId())
                .put("changeCursor",value.getChangeCursor()).put("expiresAt",value.getExpiresAt()));
    }
    private PageRequest page(String snapshotId,long after,int limit){
        return PageRequest.newBuilder().setSnapshotId(snapshotId).setAfter(after).setLimit(limit).build();
    }
    private ResponseEntity<ObjectNode> render(RosterPage page){
        var out=json.createObjectNode().put("nextCursor",page.getNextCursor()).put("hasMore",page.getHasMore());
        var rows=out.putArray("entries");
        for(var item:page.getEntriesList()){
            var row=rows.addObject().put("enrollmentId",item.getEnrollmentId()).put("revision",item.getRevision()).put("operation",item.getOperation());
            if(item.hasStudentId())row.put("studentId",item.getStudentId());
            if(item.hasAcademicYear())row.put("academicYear",item.getAcademicYear());
            if(item.hasClassId())row.put("classId",item.getClassId());
            if(item.hasStudentNumber())row.put("studentNumber",item.getStudentNumber());
            if(item.hasStatus())row.put("status",item.getStatus());
        }
        return ok(out);
    }
    @GetMapping(ROWS)
    ResponseEntity<ObjectNode> rows(@RequestHeader(value="Authorization",required=false) String bearer,@PathVariable String snapshotId,
            @RequestParam(defaultValue="0") long after,@RequestParam(defaultValue="50") int limit){
        return render(gateway.forSession(stub,bearer).readSnapshot(page(snapshotId,after,limit)));
    }
    @GetMapping(CHANGES)
    ResponseEntity<ObjectNode> changes(@RequestHeader(value="Authorization",required=false) String bearer,@PathVariable String snapshotId,
            @RequestParam long after,@RequestParam(defaultValue="50") int limit){
        return render(gateway.forSession(stub,bearer).readChanges(page(snapshotId,after,limit)));
    }
    // Spring MVC의 요청·응답 디버그 로그도 DTO의 문자열 표현을 사용한다.
    record DelegationToken(String token, String expiresAt) {
        @Override public String toString() { return "DelegationToken[redacted]"; }
    }

    record ResolutionBody(JsonNode token, JsonNode scope, JsonNode classId, JsonNode weekOf) {
        @Override public String toString() { return "ResolutionBody[redacted]"; }

        ResolveRequest.Builder request() {
            if (token == null || !token.isString() || scope == null || !scope.isString()) {
                throw Status.INVALID_ARGUMENT.asRuntimeException();
            }
            var request = ResolveRequest.newBuilder().setToken(token.stringValue()).setScope(scope.stringValue());
            if (classId != null && !classId.isNull()) {
                if (!classId.isIntegralNumber() || !classId.canConvertToLong()) {
                    throw Status.INVALID_ARGUMENT.asRuntimeException();
                }
                request.setClassId(classId.longValue());
            }
            return request;
        }
    }

    @PostMapping(DELEGATE)
    ResponseEntity<DelegationToken> issue(@RequestHeader(value="Authorization",required=false) String bearer,
            @RequestBody ObjectNode body) {
        var req=DelegationRequest.newBuilder().setServiceId(number(body,"serviceId")).setScope(string(body,"scope"));
        if(body.hasNonNull("classId"))req.setClassId(number(body,"classId"));
        var result=gateway.forSession(stub,bearer).delegate(req.build());
        return ok(new DelegationToken(result.getToken(), result.getExpiresAt()));
    }

    @PostMapping(RESOLVE)
    ResponseEntity<ObjectNode> resolve(@RequestHeader(value="Authorization",required=false) String bearer,
            @RequestBody ResolutionBody body) {
        var request = body.request();
        var week = body.weekOf();
        if (week != null && !week.isNull()) {
            if (!week.isString()) throw Status.INVALID_ARGUMENT.asRuntimeException();
            request.setWeekOf(week.stringValue());
        }
        var subject = gateway.forSession(stub,bearer).resolve(request.build());
        var out = json.createObjectNode().put("userId",subject.getUserId()).put("serviceId",subject.getServiceId());
        if (subject.hasClassId()) out.put("classId",subject.getClassId());
        if (subject.getDaysCount() > 0) {
            var days = out.putArray("days");
            for (var day : subject.getDaysList()) {
                var item = days.addObject().put("date", day.getDate());
                if (day.hasClassId()) item.put("classId", day.getClassId());
            }
        }
        return ok(out);
    }

    @PostMapping(ROSTER)
    ResponseEntity<ObjectNode> roster(@RequestHeader(value="Authorization",required=false) String bearer,
            @RequestBody ResolutionBody body, @RequestParam(defaultValue="0") long after,
            @RequestParam(defaultValue="50") int limit) {
        return render(gateway.forSession(stub,bearer).delegatedRoster(body.request().setAfter(after).setLimit(limit).build()));
    }
    @ExceptionHandler(StatusRuntimeException.class)
    ResponseEntity<ApiError> error(StatusRuntimeException e){
        return ApiError.fromGrpc(e,"RESOURCE_NOT_FOUND","SCOPE_REVISION_CONFLICT");
    }
    @ExceptionHandler({HttpMessageNotReadableException.class,MethodArgumentTypeMismatchException.class})
    ResponseEntity<ApiError> malformed(){return ApiError.response(HttpStatus.BAD_REQUEST,"INVALID_ARGUMENT");}
}
