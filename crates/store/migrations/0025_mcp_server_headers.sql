ALTER TABLE "mcp_server" DROP COLUMN "rest";

ALTER TABLE "mcp_server" ADD COLUMN "headers" BYTEA;
