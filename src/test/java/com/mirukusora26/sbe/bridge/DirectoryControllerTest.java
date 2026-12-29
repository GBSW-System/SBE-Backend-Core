package com.mirukusora26.sbe.bridge;

import com.mirukusora26.sbe.grpc.bridge.v1.*;
import com.mirukusora26.sbe.rpc.GatewayRpc;
import com.mirukusora26.sbe.web.WebSecurityConfig;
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
import org.springframework.test.web.servlet.request.MockHttpServletRequestBuilder;

import static org.junit.jupiter.api.Assertions.assertFalse;
import static org.mockito.Mockito.*;
import static org.springframework.test.web.servlet.request.MockMvcRequestBuilders.*;
import static org.springframework.test.web.servlet.result.MockMvcResultMatchers.*;

/** Spring Security부터 직렬화·형식 검사와 gRPC 경계까지 디렉터리 HTTP 계약을 검증한다. */
@WebMvcTest(DirectoryController.class)
@Import(WebSecurityConfig.class)
class DirectoryControllerTest {
    private static final String AUTH = "Bearer fixture";
    private static final String ADMIN = "/admin/directory/groups";
    private static final String DIR = "/service-account/delegations/directory";
    @Autowired MockMvc mvc;
    @MockitoBean ManagedChannel channel;
    @MockitoBean GatewayRpc gateway;
    private SchoolBridgeGrpc.SchoolBridgeBlockingStub rpc;

    @BeforeEach
    void setup() {
        rpc = mock(SchoolBridgeGrpc.SchoolBridgeBlockingStub.class);
        when(gateway.forSession(any(SchoolBridgeGrpc.SchoolBridgeBlockingStub.class), eq(AUTH))).thenReturn(rpc);
    }

    private MockHttpServletRequestBuilder body(MockHttpServletRequestBuilder builder, String input) {
        return builder.header(HttpHeaders.AUTHORIZATION, AUTH).contentType(MediaType.APPLICATION_JSON).content(input);
    }

    @Test
    void adminCanCreateReplaceResolveAndShareWithDistinctTargets() throws Exception {
        var group = DirectoryGroup.newBuilder().setGroupId(18).setRevision(1).setKind("CUSTOM").setName("실습").build();
        when(rpc.createDirectoryGroup(any())).thenReturn(group);
        when(rpc.replaceDirectoryMembers(any())).thenReturn(group.toBuilder().setRevision(2).build());
        when(rpc.resolveDirectoryGroup(any())).thenReturn(group.toBuilder().setKind("CLASS").setGroupId(8).build());
        when(rpc.setDirectoryGrant(any())).thenReturn(group);
        mvc.perform(body(post(ADMIN), "{\"name\":\"실습\",\"userIds\":[3]}"))
                .andExpect(status().isCreated()).andExpect(jsonPath("$.groupId").value(18));
        mvc.perform(body(put(ADMIN + "/18/members"), "{\"expectedRevision\":1,\"userIds\":[]}"))
                .andExpect(status().isOk()).andExpect(jsonPath("$.revision").value(2));
        mvc.perform(body(post(ADMIN + "/resolve"), "{\"sourceId\":18,\"kind\":\"CLASS\"}"))
                .andExpect(status().isOk()).andExpect(jsonPath("$.groupId").value(8));
        for (String route : new String[]{"/teachers/6", "/services/6"}) {
            mvc.perform(body(put(ADMIN + "/18" + route), "{\"expiresAtUnixSeconds\":2000000000}"))
                    .andExpect(status().isOk());
            mvc.perform(body(delete(ADMIN + "/18" + route), "")).andExpect(status().isOk());
        }
        verify(rpc).setDirectoryGrant(DirectoryGrant.newBuilder().setGroupId(18).setGranted(true)
                .setTeacherId(6).setExpiresAtUnixSeconds(2000000000).build());
        verify(rpc).setDirectoryGrant(DirectoryGrant.newBuilder().setGroupId(18).setServiceId(6).build());
    }

    @Test
    void teacherSelectionUsesDelegationOnceAndKeepsCursorAndServiceIsolation() throws Exception {
        var first = DirectoryUsers.newBuilder().setSelectionId("selection").setNextAfterId(3)
                .addItems(DirectoryUser.newBuilder().setUserId(3).setName("학생")).build();
        when(rpc.createDirectorySelection(DirectorySelection.newBuilder().setToken("delegation").setMode("SYNC")
                .addGroupIds(18).addUserIds(3).addExcludeUserIds(4).setLimit(1).build())).thenReturn(first);
        mvc.perform(body(post(DIR + "/selections/resolve"), """
            {"token":"delegation","mode":"SYNC","groupIds":[18],"userIds":[3],"excludeUserIds":[4],"limit":1}
            """)).andExpect(status().isOk()).andExpect(header().string("Cache-Control", "no-store"))
                .andExpect(jsonPath("$.items[0].userId").value(3)).andExpect(jsonPath("$.items[0].name").value("학생"))
                .andExpect(jsonPath("$.selectionId").value("selection")).andExpect(jsonPath("$.nextAfterId").value(3))
                .andExpect(jsonPath("$.token").doesNotExist());
        var input = DirectoryRead.newBuilder().setSelectionId("selection").setAfterId(3).setLimit(100).build();
        when(rpc.readDirectorySelection(input)).thenReturn(first.toBuilder().clearItems().clearNextAfterId().build())
                .thenThrow(Status.PERMISSION_DENIED.asRuntimeException()).thenThrow(Status.NOT_FOUND.asRuntimeException());
        String read = "/service-account/directory/selections/selection/members";
        mvc.perform(body(post(read), "{\"afterId\":3}")).andExpect(status().isOk())
                .andExpect(jsonPath("$.items").isEmpty()).andExpect(jsonPath("$.nextAfterId").doesNotExist());
        mvc.perform(body(post(read), "{\"afterId\":3}")).andExpect(status().isForbidden());
        mvc.perform(body(post(read), "{\"afterId\":3}")).andExpect(status().isNotFound());
        when(rpc.myDirectorySelections(DirectorySelf.newBuilder().setToken("self").build()))
                .thenReturn(DirectoryMatches.newBuilder().addSelectionIds("selection").build());
        mvc.perform(body(post(DIR + "/my-selections"), "{\"token\":\"self\"}")).andExpect(status().isOk())
                .andExpect(jsonPath("$.selectionIds[0]").value("selection")).andExpect(jsonPath("$.items").doesNotExist());
    }

    /** 위임 값이 들어오면 페이지마다 그대로 검증하며 실패 시 서비스 동기화로 재시도하지 않는다. */
    @Test
    void optionalReadTokenIsCheckedAndCannotFallBackToServiceReads() throws Exception {
        String read = "/service-account/directory/selections/selection/members";
        var input = DirectoryRead.newBuilder().setSelectionId("selection").setAfterId(3)
                .setLimit(100).setToken("viewer-delegation").build();
        when(rpc.readDirectorySelection(input)).thenReturn(DirectoryUsers.newBuilder().setSelectionId("selection").build())
                .thenThrow(Status.PERMISSION_DENIED.asRuntimeException());
        String json = """
                {"afterId":3,"token":"viewer-delegation"}
                """;
        mvc.perform(body(post(read), json)).andExpect(status().isOk())
                .andExpect(jsonPath("$.selectionId").value("selection")).andExpect(jsonPath("$.token").doesNotExist());
        mvc.perform(body(post(read), json)).andExpect(status().isForbidden());
        for (String value : new String[]{"null","true","123","[]","{}"}) {
            mvc.perform(body(post(read), "{\"token\":" + value + "}")).andExpect(status().isBadRequest());
        }
        verify(rpc, times(2)).readDirectorySelection(input);
        verifyNoMoreInteractions(rpc);
        var request = new DirectoryController.DirectoryReadBody();
        request.token = tools.jackson.databind.node.StringNode.valueOf("viewer-delegation");
        assertFalse(request.toString().contains("viewer-delegation"));
    }

    @Test
    void delegatedLookupsExposeOnlyDirectoryFields() throws Exception {
        var group = DirectoryGroup.newBuilder().setGroupId(18).setRevision(5).setKind("CLASS").setName("교실");
        when(rpc.findDirectoryGroups(any())).thenReturn(DirectoryGroups.newBuilder().addItems(group).build());
        when(rpc.findDirectoryUsers(any())).thenReturn(DirectoryUsers.getDefaultInstance());
        when(rpc.resolveDirectoryUsers(any())).thenReturn(DirectoryUsers.getDefaultInstance());
        mvc.perform(body(post(DIR + "/groups/search"), "{\"token\":\"t\",\"kind\":\"CLASS\"}"))
                .andExpect(status().isOk()).andExpect(jsonPath("$.items[0].groupId").value(18))
                .andExpect(jsonPath("$.items[0].revision").doesNotExist());
        mvc.perform(body(post(DIR + "/groups/18/members"), "{\"token\":\"t\"}")).andExpect(status().isOk());
        mvc.perform(body(post(DIR + "/users/search"), "{\"token\":\"t\",\"query\":\"학생\"}")).andExpect(status().isOk());
        mvc.perform(body(post(DIR + "/users/resolve"), "{\"token\":\"t\",\"userIds\":[3]}")).andExpect(status().isOk());
        verify(rpc).findDirectoryUsers(DirectorySearch.newBuilder().setToken("t").setGroupId(18).setLimit(100).build());
        verify(rpc).findDirectoryUsers(DirectorySearch.newBuilder().setToken("t").setQuery("학생").setLimit(100).build());
    }

    @Test
    void invalidValuesFailBeforeRpcAndSensitiveBodiesAreRedacted() throws Exception {
        for (String invalid : new String[]{"[1.5]", "[\"3\"]", "[0]", "[true]", "5", "null"}) {
            mvc.perform(body(post(DIR + "/users/resolve"), "{\"token\":\"t\",\"userIds\":" + invalid + "}"))
                    .andExpect(status().isBadRequest());
        }
        mvc.perform(body(post(DIR + "/groups/search"), "{\"token\":\"t\",\"limit\":501}")).andExpect(status().isBadRequest());
        mvc.perform(body(post(DIR + "/my-selections"), "{\"token\":true}")).andExpect(status().isBadRequest());
        mvc.perform(body(put(ADMIN + "/2/members"), "{\"expectedRevision\":2}")).andExpect(status().isBadRequest());
        verifyNoInteractions(rpc);
        var secret = tools.jackson.databind.node.StringNode.valueOf("never-log-this");
        assertFalse(new DirectoryController.DirectorySelectionBody(secret,null,null,null,null,null).toString().contains("never-log-this"));
        assertFalse(new DirectoryController.DirectorySelfBody(secret).toString().contains("never-log-this"));
    }
}
