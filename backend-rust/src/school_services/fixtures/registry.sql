INSERT INTO users (name,account_type,status) VALUES ('서비스 운영자','OFFICIAL','ACTIVE');
INSERT INTO user_sessions(user_id,token_hash,expires_at)
SELECT id,sha256(convert_to('registry-admin-test','UTF8')), now()+interval '1 hour' FROM users;
INSERT INTO user_permissions(user_id,permission_id)
SELECT u.id,p.id FROM users u CROSS JOIN permissions p WHERE p.code='core.services.manage';
