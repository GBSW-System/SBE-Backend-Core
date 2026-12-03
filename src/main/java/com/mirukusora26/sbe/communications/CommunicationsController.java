package com.mirukusora26.sbe.communications;

import com.google.protobuf.Empty;
import com.mirukusora26.sbe.grpc.communications.v1.AcknowledgmentPageRequest;
import com.mirukusora26.sbe.grpc.communications.v1.AcknowledgmentWrite;
import com.mirukusora26.sbe.grpc.communications.v1.Announcement;
import com.mirukusora26.sbe.grpc.communications.v1.AnnouncementQuery;
import com.mirukusora26.sbe.grpc.communications.v1.AnnouncementRevisionPageRequest;
import com.mirukusora26.sbe.grpc.communications.v1.AnnouncementWrite;
import com.mirukusora26.sbe.grpc.communications.v1.AnnouncementsPageRequest;
import com.mirukusora26.sbe.grpc.communications.v1.CommunicationsGrpc;
import com.mirukusora26.sbe.grpc.communications.v1.Notification;
import com.mirukusora26.sbe.grpc.communications.v1.NotificationId;
import com.mirukusora26.sbe.grpc.communications.v1.NotificationPageRequest;
import com.mirukusora26.sbe.grpc.communications.v1.NotificationType;
import com.mirukusora26.sbe.grpc.communications.v1.NotificationTypePageRequest;
import com.mirukusora26.sbe.grpc.communications.v1.NotificationTypeWrite;
import com.mirukusora26.sbe.grpc.communications.v1.SendNotificationRequest;
import com.mirukusora26.sbe.rpc.GatewayRpc;
import com.mirukusora26.sbe.web.ApiError;
import io.grpc.ManagedChannel;
import io.grpc.Status;
import io.grpc.StatusRuntimeException;
import io.swagger.v3.oas.annotations.media.Content;
import io.swagger.v3.oas.annotations.media.Schema;
import jakarta.servlet.http.HttpServletRequest;
import java.util.List;
import org.springframework.http.CacheControl;
import org.springframework.http.HttpHeaders;
import org.springframework.http.HttpStatus;
import org.springframework.http.MediaType;
import org.springframework.http.ResponseEntity;
import org.springframework.http.converter.HttpMessageNotReadableException;
import org.springframework.security.web.servlet.util.matcher.PathPatternRequestMatcher;
import org.springframework.security.web.util.matcher.RequestMatcher;
import org.springframework.web.bind.annotation.ExceptionHandler;
import org.springframework.web.bind.annotation.GetMapping;
import org.springframework.web.bind.annotation.PathVariable;
import org.springframework.web.bind.annotation.PostMapping;
import org.springframework.web.bind.annotation.PutMapping;
import org.springframework.web.bind.annotation.RequestBody;
import org.springframework.web.bind.annotation.RequestParam;
import org.springframework.web.bind.annotation.RestController;
import org.springframework.web.method.annotation.MethodArgumentTypeMismatchException;
import tools.jackson.databind.node.ObjectNode;

import static org.springframework.http.HttpMethod.GET;
import static org.springframework.http.HttpMethod.POST;
import static org.springframework.http.HttpMethod.PUT;

/** 서비스 알림함과 공지의 REST 요청을 검증하고 코어 인증 RPC에 전달한다. */
@RestController
public class CommunicationsController {
    private static final String SERVICE_NOTIFICATIONS = "/service-account/notifications";
    private static final String NOTIFICATIONS = "/me/notifications";
    private static final String UNREAD_COUNT = NOTIFICATIONS + "/unread-count";
    private static final String READ = NOTIFICATIONS + "/{id}/read";
    private static final String TYPES = "/admin/services/{serviceId}/notification-types";
    private static final String TYPE = TYPES + "/{typeCode}";
    private static final String OWN_ANNOUNCEMENTS = "/me/announcements";
    private static final String OWN_ANNOUNCEMENT = OWN_ANNOUNCEMENTS + "/{id}";
    private static final String ACK = OWN_ANNOUNCEMENT + "/acknowledgment";
    private static final String ADMIN_ANNOUNCEMENTS = "/admin/announcements";
    private static final String ADMIN_ANNOUNCEMENT = ADMIN_ANNOUNCEMENTS + "/{id}";
    private static final String REVISIONS = ADMIN_ANNOUNCEMENT + "/revisions";
    private static final String ACKNOWLEDGMENTS = ADMIN_ANNOUNCEMENT + "/acknowledgments";

    private final GatewayRpc gateway;
    private final CommunicationsGrpc.CommunicationsBlockingStub stub;

    CommunicationsController(ManagedChannel channel, GatewayRpc gateway) {
        this.gateway = gateway;
        this.stub = CommunicationsGrpc.newBlockingStub(channel);
    }

    public static RequestMatcher[] readMatchers() {
        var p = PathPatternRequestMatcher.withDefaults();
        return new RequestMatcher[]{
                p.matcher(GET, NOTIFICATIONS), p.matcher(GET, UNREAD_COUNT), p.matcher(GET, TYPES),
                p.matcher(GET, OWN_ANNOUNCEMENTS), p.matcher(GET, OWN_ANNOUNCEMENT),
                p.matcher(GET, ADMIN_ANNOUNCEMENTS), p.matcher(GET, ADMIN_ANNOUNCEMENT),
                p.matcher(GET, REVISIONS), p.matcher(GET, ACKNOWLEDGMENTS)
        };
    }

    public static RequestMatcher[] writeMatchers() {
        var p = PathPatternRequestMatcher.withDefaults();
        return new RequestMatcher[]{
                p.matcher(POST, SERVICE_NOTIFICATIONS), p.matcher(PUT, READ), p.matcher(PUT, TYPE),
                p.matcher(PUT, ACK), p.matcher(POST, ADMIN_ANNOUNCEMENTS), p.matcher(PUT, ADMIN_ANNOUNCEMENT)
        };
    }

    private CommunicationsGrpc.CommunicationsBlockingStub session(HttpServletRequest request) {
        var values = request.getHeaders(HttpHeaders.AUTHORIZATION);
        if (!values.hasMoreElements()) throw Status.UNAUTHENTICATED.asRuntimeException();
        String bearer = values.nextElement();
        if (values.hasMoreElements()) throw Status.UNAUTHENTICATED.asRuntimeException();
        return gateway.forSession(stub, bearer);
    }

    record SendBody(long recipientUserId, String typeCode, String resourceId, String idempotencyKey) {}
    record CreateResult(long id) {}
    record Count(long count) {}
    record NotificationView(long id, long serviceId, String typeCode, String resourceId, String label,
                            long createdAtUnixSeconds, Long readAtUnixSeconds) {
        static NotificationView from(Notification data) {
            return new NotificationView(data.getId(), data.getServiceId(), data.getTypeCode(), data.getResourceId(),
                    data.getLabel(), data.getCreatedAtUnixSeconds(),
                    data.hasReadAtUnixSeconds() ? data.getReadAtUnixSeconds() : null);
        }
    }
    record NotificationList(List<NotificationView> items, Long nextBeforeId) {}
    record NotificationTypeBody(Long expectedRevision, String label, String recipients, Boolean active) {}
    record NotificationTypeView(String typeCode, String label, String recipients, boolean active, long revision) {
        static NotificationTypeView from(NotificationType data) {
            return new NotificationTypeView(data.getTypeCode(), data.getLabel(), data.getRecipients(),
                    data.getActive(), data.getRevision());
        }
    }
    record NotificationTypes(List<NotificationTypeView> items) {}
    record AnnouncementBody(Long expectedRevision, String title, String body, String audience, Long targetId,
                            Boolean published, Boolean requiresAcknowledgment) {
        @Override public String toString() { return "AnnouncementBody[redacted]"; }
    }
    record AnnouncementView(long id, long revision, String title, String body, String audience, Long targetId,
                            boolean published, boolean requiresAcknowledgment, long updatedAtUnixSeconds,
                            Long acknowledgedAtUnixSeconds) {
        static AnnouncementView from(Announcement data) {
            return new AnnouncementView(data.getId(), data.getRevision(), data.getTitle(), data.getBody(),
                    data.getAudience(), data.hasTargetId() ? data.getTargetId() : null, data.getPublished(),
                    data.getRequiresAcknowledgment(), data.getUpdatedAtUnixSeconds(),
                    data.hasAcknowledgedAtUnixSeconds() ? data.getAcknowledgedAtUnixSeconds() : null);
        }
        @Override public String toString() { return "AnnouncementView[id=" + id + ",revision=" + revision + "]"; }
    }
    record AnnouncementList(List<AnnouncementView> items, Long nextBeforeId) {}
    record Revisions(List<AnnouncementView> items, Long nextBeforeRevision) {}
    record AckBody(Long revision) {}
    record AcknowledgmentView(long userId, long acknowledgedAtUnixSeconds) {}
    record Acknowledgments(long revision, List<AcknowledgmentView> items, Long nextAfterId) {}

    @PostMapping(value = SERVICE_NOTIFICATIONS, consumes = MediaType.APPLICATION_JSON_VALUE)
    ResponseEntity<CreateResult> send(HttpServletRequest request,
            @io.swagger.v3.oas.annotations.parameters.RequestBody(required = true,
                    content = @Content(schema = @Schema(implementation = SendBody.class)))
            @RequestBody ObjectNode body) {
        var recipient = body.path("recipientUserId");
        if (body.size() != 4 || !recipient.isIntegralNumber() || !recipient.canConvertToLong()) throw invalid();
        var result = session(request).sendNotification(SendNotificationRequest.newBuilder()
                .setRecipientUserId(recipient.longValue()).setTypeCode(field(body, "typeCode"))
                .setResourceId(field(body, "resourceId")).setIdempotencyKey(field(body, "idempotencyKey")).build());
        return response(HttpStatus.OK, new CreateResult(result.getId()));
    }

    @GetMapping(NOTIFICATIONS)
    ResponseEntity<NotificationList> notifications(HttpServletRequest request,
            @RequestParam(required = false) Long beforeId, @RequestParam(required = false) Integer limit,
            @RequestParam(defaultValue = "false") boolean unread) {
        var q = NotificationPageRequest.newBuilder().setUnread(unread);
        if (beforeId != null) q.setBeforeId(beforeId);
        if (limit != null) q.setLimit(limit);
        var result = session(request).listNotifications(q.build());
        return response(HttpStatus.OK, new NotificationList(result.getItemsList().stream().map(NotificationView::from).toList(),
                result.hasNextBeforeId() ? result.getNextBeforeId() : null));
    }

    @GetMapping(UNREAD_COUNT)
    ResponseEntity<Count> unreadCount(HttpServletRequest request) {
        return response(HttpStatus.OK, new Count(session(request).countUnread(Empty.getDefaultInstance()).getCount()));
    }

    @PutMapping(READ)
    ResponseEntity<Void> read(HttpServletRequest request, @PathVariable long id) {
        session(request).readNotification(NotificationId.newBuilder().setId(id).build());
        return noContent();
    }

    @GetMapping(TYPES)
    ResponseEntity<NotificationTypes> notificationTypes(HttpServletRequest request, @PathVariable long serviceId) {
        var result = session(request).listNotificationTypes(NotificationTypePageRequest.newBuilder()
                .setServiceId(serviceId).build());
        return response(HttpStatus.OK, new NotificationTypes(result.getItemsList().stream().map(NotificationTypeView::from).toList()));
    }

    @PutMapping(value = TYPE, consumes = MediaType.APPLICATION_JSON_VALUE)
    ResponseEntity<NotificationTypeView> saveType(HttpServletRequest request, @PathVariable long serviceId,
            @PathVariable String typeCode, @RequestBody NotificationTypeBody body) {
        if (body.expectedRevision() == null || body.label() == null || body.recipients() == null || body.active() == null) {
            throw invalid();
        }
        var result = session(request).saveNotificationType(NotificationTypeWrite.newBuilder()
                .setServiceId(serviceId).setTypeCode(typeCode).setLabel(body.label()).setRecipients(body.recipients())
                .setExpectedRevision(body.expectedRevision()).setActive(body.active()).build());
        return response(HttpStatus.OK, NotificationTypeView.from(result));
    }

    @GetMapping(OWN_ANNOUNCEMENTS)
    ResponseEntity<AnnouncementList> myAnnouncements(HttpServletRequest request,
            @RequestParam(required = false) Long beforeId, @RequestParam(required = false) Integer limit) {
        return announcements(request, beforeId, limit, false);
    }

    @GetMapping(ADMIN_ANNOUNCEMENTS)
    ResponseEntity<AnnouncementList> adminAnnouncements(HttpServletRequest request,
            @RequestParam(required = false) Long beforeId, @RequestParam(required = false) Integer limit) {
        return announcements(request, beforeId, limit, true);
    }

    private ResponseEntity<AnnouncementList> announcements(HttpServletRequest request, Long before, Integer limit, boolean admin) {
        var q = AnnouncementsPageRequest.newBuilder().setAdmin(admin);
        if (before != null) q.setBeforeId(before);
        if (limit != null) q.setLimit(limit);
        var result = session(request).listAnnouncements(q.build());
        return response(HttpStatus.OK, new AnnouncementList(result.getItemsList().stream().map(AnnouncementView::from).toList(),
                result.hasNextBeforeId() ? result.getNextBeforeId() : null));
    }

    @GetMapping(OWN_ANNOUNCEMENT)
    ResponseEntity<AnnouncementView> myAnnouncement(HttpServletRequest request, @PathVariable long id) {
        return announcement(request, id, false);
    }

    @GetMapping(ADMIN_ANNOUNCEMENT)
    ResponseEntity<AnnouncementView> adminAnnouncement(HttpServletRequest request, @PathVariable long id) {
        return announcement(request, id, true);
    }

    private ResponseEntity<AnnouncementView> announcement(HttpServletRequest request, long id, boolean admin) {
        var result = session(request).getAnnouncement(AnnouncementQuery.newBuilder().setId(id).setAdmin(admin).build());
        return response(HttpStatus.OK, AnnouncementView.from(result));
    }

    @PostMapping(value = ADMIN_ANNOUNCEMENTS, consumes = MediaType.APPLICATION_JSON_VALUE)
    ResponseEntity<AnnouncementView> create(HttpServletRequest request, @RequestBody AnnouncementBody body) {
        if (body.expectedRevision() != null) throw invalid();
        return response(HttpStatus.CREATED, AnnouncementView.from(session(request).createAnnouncement(write(body).build())));
    }

    @PutMapping(value = ADMIN_ANNOUNCEMENT, consumes = MediaType.APPLICATION_JSON_VALUE)
    ResponseEntity<AnnouncementView> update(HttpServletRequest request, @PathVariable long id,
            @RequestBody AnnouncementBody body) {
        if (body.expectedRevision() == null) throw invalid();
        var saved = session(request).updateAnnouncement(write(body).setId(id)
                .setExpectedRevision(body.expectedRevision()).build());
        return response(HttpStatus.OK, AnnouncementView.from(saved));
    }

    private static AnnouncementWrite.Builder write(AnnouncementBody body) {
        if (body.title() == null || body.body() == null || body.audience() == null
                || body.published() == null || body.requiresAcknowledgment() == null) throw invalid();
        var q = AnnouncementWrite.newBuilder().setTitle(body.title()).setBody(body.body()).setAudience(body.audience())
                .setPublished(body.published()).setRequiresAcknowledgment(body.requiresAcknowledgment());
        if (body.targetId() != null) q.setTargetId(body.targetId());
        return q;
    }

    @GetMapping(REVISIONS)
    ResponseEntity<Revisions> revisions(HttpServletRequest request, @PathVariable long id,
            @RequestParam(required = false) Long beforeRevision, @RequestParam(required = false) Integer limit) {
        var q = AnnouncementRevisionPageRequest.newBuilder().setId(id);
        if (beforeRevision != null) q.setBeforeRevision(beforeRevision);
        if (limit != null) q.setLimit(limit);
        var result = session(request).listAnnouncementRevisions(q.build());
        return response(HttpStatus.OK, new Revisions(result.getItemsList().stream().map(AnnouncementView::from).toList(),
                result.hasNextBeforeRevision() ? result.getNextBeforeRevision() : null));
    }

    @PutMapping(value = ACK, consumes = MediaType.APPLICATION_JSON_VALUE)
    ResponseEntity<Void> acknowledge(HttpServletRequest request, @PathVariable long id, @RequestBody AckBody body) {
        if (body.revision() == null) throw invalid();
        session(request).acknowledgeAnnouncement(AcknowledgmentWrite.newBuilder().setId(id).setRevision(body.revision()).build());
        return noContent();
    }

    @GetMapping(ACKNOWLEDGMENTS)
    ResponseEntity<Acknowledgments> acknowledgments(HttpServletRequest request, @PathVariable long id,
            @RequestParam(required = false) Long revision, @RequestParam(required = false) Long afterId,
            @RequestParam(required = false) Integer limit) {
        var q = AcknowledgmentPageRequest.newBuilder().setId(id);
        if (revision != null) q.setRevision(revision);
        if (afterId != null) q.setAfterId(afterId);
        if (limit != null) q.setLimit(limit);
        var result = session(request).listAcknowledgments(q.build());
        var rows = result.getItemsList().stream().map(a -> new AcknowledgmentView(a.getUserId(), a.getAcknowledgedAtUnixSeconds())).toList();
        return response(HttpStatus.OK, new Acknowledgments(result.getRevision(), rows,
                result.hasNextAfterId() ? result.getNextAfterId() : null));
    }

    private static String field(ObjectNode body, String key) {
        var value = body.path(key);
        if (!value.isString()) throw invalid();
        return value.stringValue();
    }

    private static StatusRuntimeException invalid() {
        return Status.INVALID_ARGUMENT.asRuntimeException();
    }

    @ExceptionHandler({HttpMessageNotReadableException.class, MethodArgumentTypeMismatchException.class})
    ResponseEntity<ApiError> invalidBody() {
        return grpcError(invalid());
    }

    @ExceptionHandler(StatusRuntimeException.class)
    ResponseEntity<ApiError> grpcError(StatusRuntimeException error) {
        var mapped = error.getStatus().getCode() == Status.Code.FAILED_PRECONDITION
                ? ApiError.response(HttpStatus.CONFLICT, "COMMUNICATION_PRECONDITION_FAILED")
                : ApiError.fromGrpc(error, "COMMUNICATION_NOT_FOUND", "COMMUNICATION_CONFLICT");
        var headers = HttpHeaders.copyOf(mapped.getHeaders());
        headers.setCacheControl(CacheControl.noStore());
        return new ResponseEntity<>(mapped.getBody(), headers, mapped.getStatusCode());
    }

    private static <T> ResponseEntity<T> response(HttpStatus status, T body) {
        return ResponseEntity.status(status).cacheControl(CacheControl.noStore()).body(body);
    }

    private static ResponseEntity<Void> noContent() {
        return ResponseEntity.noContent().cacheControl(CacheControl.noStore()).build();
    }
}
