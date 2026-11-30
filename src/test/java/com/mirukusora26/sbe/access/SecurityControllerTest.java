package com.mirukusora26.sbe.access;

import com.mirukusora26.sbe.web.WebSecurityConfig;
import com.mirukusora26.sbe.grpc.security.v1.AccessAuditEntry;
import com.mirukusora26.sbe.grpc.security.v1.ListAccessAuditResponse;
import com.mirukusora26.sbe.grpc.security.v1.LoginResponse;
import io.grpc.Status;
import org.junit.jupiter.api.Test;
import org.junit.jupiter.params.ParameterizedTest;
import org.junit.jupiter.params.provider.CsvSource;
import org.junit.jupiter.params.provider.ValueSource;
import org.springframework.beans.factory.annotation.Autowired;
import org.springframework.boot.webmvc.test.autoconfigure.WebMvcTest;
import org.springframework.context.annotation.Import;
import org.springframework.http.HttpHeaders;
import org.springframework.http.MediaType;
import org.springframework.test.context.bean.override.mockito.MockitoBean;
import org.springframework.test.web.servlet.MockMvc;

import static com.mirukusora26.sbe.grpc.security.v1.PermissionOverride.*;
import static org.hamcrest.Matchers.containsString;
import static org.hamcrest.Matchers.not;
import static org.mockito.Mockito.*;
import static org.springframework.test.web.servlet.request.MockMvcRequestBuilders.*;
import static org.springframework.test.web.servlet.result.MockMvcResultMatchers.*;

@WebMvcTest(SecurityController.class)
@Import(WebSecurityConfig.class)
class SecurityControllerTest {
    private static final String BEARER = "Bearer example-session";
    private static final String ROLE = "/admin/users/12/roles/7";
    private static final String PERMISSION = "/admin/users/12/permissions/4";

    @Autowired private MockMvc mvc;
    @MockitoBean private SecurityClient client;

    @Test
    void loginReturnsUncachedSessionAndKeepsPasswordWhitespace() throws Exception {
        when(client.login("student", " pass ")).thenReturn(LoginResponse.newBuilder()
                .setAccessToken("new-session").setExpiresAtUnixSeconds(16000).build());
        mvc.perform(post("/auth/login").contentType(MediaType.APPLICATION_JSON)
                        .content("{\"loginId\":\"student\",\"password\":\" pass \"}"))
                .andExpect(status().isOk())
                .andExpect(header().string(HttpHeaders.CACHE_CONTROL, containsString("no-store")))
                .andExpect(jsonPath("$.accessToken").value("new-session"))
                .andExpect(jsonPath("$.expiresAtUnixSeconds").value(16000))
                .andExpect(jsonPath("$.password").doesNotExist());
    }

    @Test
    void brokenLoginDoesNotExposeRawCredentials() throws Exception {
        mvc.perform(post("/auth/login").contentType(MediaType.APPLICATION_JSON)
                        .content("{\"loginId\":\"student\",\"password\":bare-password}"))
                .andExpect(status().isBadRequest())
                .andExpect(jsonPath("$.code").value("INVALID_REQUEST_BODY"))
                .andExpect(content().string(not(containsString("bare-password"))));
        verifyNoInteractions(client);
    }

    @ParameterizedTest
    @ValueSource(strings = {"{}", "{\"loginId\":12,\"password\":\"x\"}", "{\"loginId\":\"u\",\"password\":0}"})
    void requiresTextCredentials(String body) throws Exception {
        mvc.perform(post("/auth/login").contentType(MediaType.APPLICATION_JSON).content(body))
                .andExpect(status().isBadRequest()).andExpect(jsonPath("$.code").value("INVALID_ARGUMENT"));
        verifyNoInteractions(client);
    }

    @Test
    void refusesOversizedLoginBeforeRpc() throws Exception {
        mvc.perform(post("/auth/login").contentType(MediaType.APPLICATION_JSON).content(" ".repeat(16385)))
                .andExpect(status().is(413));
        verifyNoInteractions(client);
    }

    @ParameterizedTest
    @CsvSource({"UNAUTHENTICATED,401,AUTHENTICATION_REQUIRED", "RESOURCE_EXHAUSTED,429,RESOURCE_EXHAUSTED"})
    void loginMapsRustFailureWithoutUpstreamDetails(Status.Code code, int statusCode, String apiCode) throws Exception {
        when(client.login("someone", "pass")).thenThrow(Status.fromCode(code)
                .withDescription("internal credential detail").asRuntimeException());
        mvc.perform(post("/auth/login").contentType(MediaType.APPLICATION_JSON)
                        .content("{\"loginId\":\"someone\",\"password\":\"pass\"}"))
                .andExpect(status().is(statusCode)).andExpect(jsonPath("$.code").value(apiCode))
                .andExpect(content().string(not(containsString("credential detail"))));
    }

    @Test
    void logsOutPresentedBearer() throws Exception {
        mvc.perform(post("/auth/logout").header(HttpHeaders.AUTHORIZATION, BEARER))
                .andExpect(status().isNoContent());
        verify(client).logout(BEARER);
    }

    @Test
    void assignsAndRemovesRole() throws Exception {
        mvc.perform(put(ROLE).header(HttpHeaders.AUTHORIZATION, BEARER)).andExpect(status().isNoContent());
        mvc.perform(delete(ROLE).header(HttpHeaders.AUTHORIZATION, BEARER)).andExpect(status().isNoContent());
        verify(client).setRole(12, 7, true, null, BEARER);
        verify(client).setRole(12, 7, false, null, BEARER);
    }

    @ParameterizedTest
    @CsvSource({"PERMISSION_DENIED,403,PERMISSION_DENIED", "NOT_FOUND,404,ACCESS_TARGET_NOT_FOUND",
                "FAILED_PRECONDITION,409,ACCESS_TARGET_INACTIVE"})
    void mapsAccessDenialAndMissingOrInactiveTargets(Status.Code code, int statusCode, String apiCode) throws Exception {
        doThrow(Status.fromCode(code).asRuntimeException()).when(client).setRole(12, 7, true, null, BEARER);
        mvc.perform(put(ROLE).header(HttpHeaders.AUTHORIZATION, BEARER))
                .andExpect(status().is(statusCode)).andExpect(jsonPath("$.code").value(apiCode));
    }

    @Test
    void supportsAllowDenyAndRemovalOfOverride() throws Exception {
        for (String effect : new String[]{"ALLOW", "DENY"}) {
            mvc.perform(put(PERMISSION).header(HttpHeaders.AUTHORIZATION, BEARER)
                            .contentType(MediaType.APPLICATION_JSON).content("{\"effect\":\"" + effect + "\"}"))
                    .andExpect(status().isNoContent());
        }
        mvc.perform(delete(PERMISSION).header(HttpHeaders.AUTHORIZATION, BEARER)).andExpect(status().isNoContent());
        verify(client).setPermission(12, 4, PERMISSION_OVERRIDE_ALLOW, null, BEARER);
        verify(client).setPermission(12, 4, PERMISSION_OVERRIDE_DENY, null, BEARER);
        verify(client).setPermission(12, 4, PERMISSION_OVERRIDE_CLEAR, null, BEARER);
    }

    @Test
    void rejectsUnknownEffectBeforeRpc() throws Exception {
        mvc.perform(put(PERMISSION).header(HttpHeaders.AUTHORIZATION, BEARER)
                        .contentType(MediaType.APPLICATION_JSON).content("{\"effect\":\"CLEAR\"}"))
                .andExpect(status().isBadRequest()).andExpect(jsonPath("$.code").value("INVALID_PERMISSION_EFFECT"));
        verifyNoInteractions(client);
    }

    @Test
    void returnsFilteredAuditPageWithActorTargetAndCursor() throws Exception {
        var entry = AccessAuditEntry.newBuilder().setId(5).setActorUserId(9).setUserId(12)
                .setResourceType("role").setResourceId(7).setRequestId("original-request-id")
                .setAction("role.grant").setOccurredAtUnixSeconds(16000).build();
        when(client.listAudit(12L, 10L, BEARER)).thenReturn(ListAccessAuditResponse.newBuilder()
                .addEntries(entry).setNextBeforeId(5).build());
        mvc.perform(get("/admin/access/audit").param("userId", "12").param("beforeId", "10")
                        .header(HttpHeaders.AUTHORIZATION, BEARER))
                .andExpect(status().isOk())
                .andExpect(jsonPath("$.entries[0].actorUserId").value(9))
                .andExpect(jsonPath("$.entries[0].userId").value(12))
                .andExpect(jsonPath("$.entries[0].resourceId").value(7))
                .andExpect(jsonPath("$.entries[0].requestId").value("original-request-id"))
                .andExpect(jsonPath("$.nextBeforeId").value(5));
    }

    @Test
    void unrelatedAdminPostStillRequiresCsrf() throws Exception {
        mvc.perform(post(ROLE).header(HttpHeaders.AUTHORIZATION, BEARER)).andExpect(status().isForbidden());
        verifyNoInteractions(client);
    }
}
