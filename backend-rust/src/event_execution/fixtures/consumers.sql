INSERT INTO users (id,name,account_type,status) VALUES (71,'학사 구독 관리자','OFFICIAL','ACTIVE');
INSERT INTO user_sessions (user_id,token_hash,expires_at)
VALUES (71,sha256(convert_to('event-admin-fixture','UTF8')),now()+interval '1 hour');
INSERT INTO user_permissions (user_id,permission_id)
SELECT 71,id FROM permissions WHERE code='core.services.manage';
INSERT INTO services(id,code,name,status) VALUES (71,'timetable','시간표','ACTIVE'),(72,'dorm','기숙사','ACTIVE'),(73,'empty','테스트','ACTIVE');
INSERT INTO service_accounts(id,service_id,client_id,name,status,token_hash)
SELECT id,id,code,name,'ACTIVE',sha256(convert_to(code::text,'UTF8')) FROM services WHERE id BETWEEN 71 AND 73;
INSERT INTO service_account_permissions (service_account_id,permission_id)
SELECT a.id,p.id FROM service_accounts a CROSS JOIN permissions p WHERE a.id IN (71,72) AND p.code IN ('service-account.jobs.schedule','service-account.events.consume');

INSERT INTO academic_years(year,start_date,end_date) VALUES(2026,'2026-01-01','2026-12-31');
INSERT INTO school_classes(id,academic_year,grade,class_number) VALUES(5,2026,1,1),(6,2026,1,2);
INSERT INTO service_roster_scopes(service_id,class_id) VALUES(71,5),(72,5);
