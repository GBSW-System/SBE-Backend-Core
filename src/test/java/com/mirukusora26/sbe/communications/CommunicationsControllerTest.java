package com.mirukusora26.sbe.communications;

import com.mirukusora26.sbe.grpc.communications.v1.Announcement;
import com.mirukusora26.sbe.grpc.communications.v1.CommunicationsGrpc;
import com.mirukusora26.sbe.grpc.communications.v1.NotificationId;
import com.mirukusora26.sbe.rpc.GatewayRpc;
import com.mirukusora26.sbe.web.WebSecurityConfig;
import io.grpc.ManagedChannel;
import io.grpc.Status;
import org.junit.jupiter.api.BeforeEach;
import org.junit.jupiter.api.Test;
import org.springframework.beans.factory.annotation.Autowired;
import org.springframework.boot.webmvc.test.autoconfigure.WebMvcTest;
import org.springframework.context.annotation.Import;
import org.springframework.test.context.bean.override.mockito.MockitoBean;
import org.springframework.test.web.servlet.MockMvc;

import static org.mockito.ArgumentMatchers.any;
import static org.mockito.ArgumentMatchers.argThat;
import static org.mockito.ArgumentMatchers.eq;
import static org.mockito.Mockito.doReturn;
import static org.mockito.Mockito.mock;
import static org.mockito.Mockito.verify;
import static org.mockito.Mockito.verifyNoInteractions;
import static org.mockito.Mockito.when;
import static org.springframework.http.MediaType.APPLICATION_JSON;
import static org.springframework.test.web.servlet.request.MockMvcRequestBuilders.get;
import static org.springframework.test.web.servlet.request.MockMvcRequestBuilders.post;
import static org.springframework.test.web.servlet.request.MockMvcRequestBuilders.put;
import static org.springframework.test.web.servlet.result.MockMvcResultMatchers.header;
import static org.springframework.test.web.servlet.result.MockMvcResultMatchers.jsonPath;
import static org.springframework.test.web.servlet.result.MockMvcResultMatchers.status;

@WebMvcTest(CommunicationsController.class)
@Import(WebSecurityConfig.class)
class CommunicationsControllerTest {
    private static final String TOKEN = "Bearer communications-test";
    private static final String SEND = "/service-account/notifications";
    private static final String VALID = """
            {"recipientUserId":3,"typeCode":"submission.graded","resourceId":"7","idempotencyKey":"result:7"}
            """;

    @Autowired MockMvc mvc;
    @MockitoBean ManagedChannel channel;
    @MockitoBean GatewayRpc gateway;

    private final CommunicationsGrpc.CommunicationsBlockingStub rpc =
            mock(CommunicationsGrpc.CommunicationsBlockingStub.class);

    @BeforeEach
    void rpcClient() {
        doReturn(rpc).when(gateway).forSession(any(CommunicationsGrpc.CommunicationsBlockingStub.class), eq(TOKEN));
    }

    @Test
    void onlySendsIdsAndTheTypeToTheCore() throws Exception {
        when(rpc.sendNotification(any())).thenReturn(NotificationId.newBuilder().setId(5).build());
        mvc.perform(post(SEND).contentType(APPLICATION_JSON).header("Authorization", TOKEN).content(VALID))
                .andExpect(status().isOk()).andExpect(header().string("Cache-Control", "no-store"))
                .andExpect(jsonPath("$.id").value(5));
        verify(rpc).sendNotification(argThat(q -> q.getRecipientUserId() == 3 && q.getTypeCode().equals("submission.graded")
                && q.getResourceId().equals("7") && q.getIdempotencyKey().equals("result:7")));
    }

    @Test
    void rejectsNotificationBodiesWithServiceSuppliedTextOrLinks() throws Exception {
        for (String key : new String[]{"body", "label", "href"}) {
            String extra = VALID.strip().replace("}", ",\"" + key + "\":\"example\"}");
            mvc.perform(post(SEND).contentType(APPLICATION_JSON).header("Authorization", TOKEN).content(extra))
                    .andExpect(status().isBadRequest());
        }
        verifyNoInteractions(rpc);
    }

    @Test
    void selfQueriesDoNotSetAdminAndAdminQueriesCheckSeparateAuthority() throws Exception {
        when(rpc.getAnnouncement(argThat(q -> q != null && !q.getAdmin())))
                .thenReturn(Announcement.newBuilder().setId(9).setRevision(2).setTitle("공지").build());
        when(rpc.getAnnouncement(argThat(q -> q != null && q.getAdmin())))
                .thenThrow(Status.PERMISSION_DENIED.asRuntimeException());
        mvc.perform(get("/me/announcements/9").header("Authorization", TOKEN))
                .andExpect(status().isOk()).andExpect(jsonPath("$.revision").value(2));
        mvc.perform(get("/admin/announcements/9").header("Authorization", TOKEN))
                .andExpect(status().isForbidden());
        mvc.perform(put("/me/announcements/9/acknowledgment").header("Authorization", TOKEN)
                        .contentType(APPLICATION_JSON).content("{\"revision\":2}"))
                .andExpect(status().isNoContent());
        verify(rpc).acknowledgeAnnouncement(argThat(q -> q.getId() == 9 && q.getRevision() == 2));
    }
}
