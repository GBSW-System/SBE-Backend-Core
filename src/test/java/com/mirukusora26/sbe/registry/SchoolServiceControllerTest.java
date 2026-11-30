package com.mirukusora26.sbe.registry;

import com.mirukusora26.sbe.web.WebSecurityConfig;
import com.mirukusora26.sbe.grpc.services.v1.*;
import io.grpc.Status;
import org.junit.jupiter.api.Test;
import org.springframework.beans.factory.annotation.Autowired;
import org.springframework.boot.webmvc.test.autoconfigure.WebMvcTest;
import org.springframework.context.annotation.Import;
import org.springframework.http.HttpHeaders;
import org.springframework.http.MediaType;
import org.springframework.test.context.bean.override.mockito.MockitoBean;
import org.springframework.test.web.servlet.MockMvc;

import static org.hamcrest.Matchers.containsString;
import static org.mockito.Mockito.*;
import static org.springframework.test.web.servlet.request.MockMvcRequestBuilders.*;
import static org.springframework.test.web.servlet.result.MockMvcResultMatchers.*;

@WebMvcTest(SchoolServiceController.class)
@Import(WebSecurityConfig.class)
class SchoolServiceControllerTest {
    @Autowired MockMvc mvc;
    @MockitoBean SchoolServiceClient client;
    private static final String AUTH = "Bearer registry-test";

    @Test
    void registrationAndLifecycleUseDependencyIdsAndExpectedRevision() throws Exception {
        var register = RegisterServiceRequest.newBuilder().setCode("dorm").setName("기숙사").addRequiredServiceIds(5).build();
        var info = ServiceInfo.newBuilder().setId(7).setCode("dorm").setName("기숙사").addRequiredServiceIds(5);
        when(client.register(register, AUTH)).thenReturn(info.setStatus("INACTIVE").setRevision(1).build());
        mvc.perform(post("/admin/services").header(HttpHeaders.AUTHORIZATION, AUTH).contentType(MediaType.APPLICATION_JSON)
                        .content("{\"code\":\"dorm\",\"name\":\"기숙사\",\"requiredServiceIds\":[5]}"))
                .andExpect(status().isCreated()).andExpect(jsonPath("$.requiredServiceIds[0]").value(5))
                .andExpect(jsonPath("$.status").value("INACTIVE"));
        var activate = SetServiceStatusRequest.newBuilder().setId(7).setActive(true).setExpectedRevision(1).build();
        when(client.status(activate, AUTH)).thenThrow(Status.FAILED_PRECONDITION.asRuntimeException());
        mvc.perform(put("/admin/services/7/status").header(HttpHeaders.AUTHORIZATION, AUTH).contentType(MediaType.APPLICATION_JSON)
                        .content("{\"active\":true,\"expectedRevision\":1}"))
                .andExpect(status().isConflict()).andExpect(jsonPath("$.code").value("SERVICE_STATE_CONFLICT"));
    }

    @Test
    void malformedRevisionNeverReachesRust() throws Exception {
        mvc.perform(put("/admin/services/7/status").contentType(MediaType.APPLICATION_JSON)
                        .content("{\"active\":true,\"expectedRevision\":9223372036854775808}"))
                .andExpect(status().isBadRequest());
        verifyNoInteractions(client);
    }

    @Test
    void issuanceAndRevocationStayUnderTheOwner() throws Exception {
        var req = IssueServiceAccountRequest.newBuilder().setServiceId(7).setName("worker").addScopes("events.consume").build();
        when(client.issue(req, AUTH)).thenReturn(IssuedServiceAccount.newBuilder().setAccountId(8).setAccessToken("demo").build());
        mvc.perform(post("/admin/services/7/accounts").header(HttpHeaders.AUTHORIZATION, AUTH)
                        .contentType(MediaType.APPLICATION_JSON).content("{\"name\":\"worker\",\"scopes\":[\"events.consume\"]}"))
                .andExpect(status().isCreated()).andExpect(header().string(HttpHeaders.CACHE_CONTROL,containsString("no-store")))
                .andExpect(jsonPath("$.accountId").value(8)).andExpect(jsonPath("$.accessToken").value("demo"));
        mvc.perform(delete("/admin/services/7/accounts/8").header(HttpHeaders.AUTHORIZATION, AUTH))
                .andExpect(status().isNoContent());
        verify(client).revoke(7, 8, AUTH);
    }

    @Test
    void ownSettingsUseTheServiceCredential() throws Exception {
        when(client.ownConfiguration(AUTH)).thenReturn(OwnConfiguration.newBuilder().setServiceId(7)
                .setConfigurationRevision(2).setConfigurationJson("{\"ready\":true}").build());
        mvc.perform(get("/service-account/configuration").header(HttpHeaders.AUTHORIZATION, AUTH))
                .andExpect(status().isOk()).andExpect(jsonPath("$.configuration.ready").value(true))
                .andExpect(jsonPath("$.serviceId").value(7));
    }
}
